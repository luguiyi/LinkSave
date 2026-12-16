package s3

import (
	"encoding/xml"
	"fmt"
	"io"
	"net/http"
	"regexp"
	"strings"

	"github.com/luguiyi/linksave-server/internal/storage"
)

func errNotFound(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusNotFound, Code: "not_found", Message: msg}
}

func errConflict(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusConflict, Code: "conflict", Message: msg}
}

func errBadPath(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusBadRequest, Code: "bad_path", Message: msg}
}

func errTooLarge(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusRequestEntityTooLarge, Code: "body_too_large", Message: msg}
}

func errIO(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: msg}
}

func errAuth(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusForbidden, Code: "auth", Message: msg}
}

func errForbidden(msg string) *storage.Error {
	return &storage.Error{Status: http.StatusForbidden, Code: "forbidden", Message: msg}
}

type s3ErrorDocument struct {
	XMLName xml.Name `xml:"Error"`
	Code    string   `xml:"Code"`
	Message string   `xml:"Message"`
}

func parseErrorDocument(data []byte) (code, message string) {
	var doc s3ErrorDocument
	if err := xml.Unmarshal(data, &doc); err == nil {
		return strings.TrimSpace(doc.Code), strings.TrimSpace(doc.Message)
	}
	return "", ""
}

var (
	signatureValuePattern = regexp.MustCompile(`(?i)Signature=([0-9a-f]+)`)
	credentialPattern     = regexp.MustCompile(`(?i)(Credential=)[^,\s]+`)
	authorizationPattern  = regexp.MustCompile(`(?i)(authorization\s*:\s*)[^\r\n]*`)
	controlCharPattern    = regexp.MustCompile(`[\x00-\x1f\x7f]+`)
)

// sanitizeMessage removes credentials, signatures and control characters from
// text that may come from a remote service before it is exposed in an error.
func (b *Backend) sanitizeMessage(text string) string {
	text = strings.TrimSpace(text)
	for _, secret := range []string{b.secretKey, b.sessionToken, b.accessKey} {
		if secret != "" {
			text = strings.ReplaceAll(text, secret, "[redacted]")
		}
	}
	text = signatureValuePattern.ReplaceAllString(text, "Signature=[redacted]")
	text = credentialPattern.ReplaceAllString(text, "${1}[redacted]")
	text = authorizationPattern.ReplaceAllString(text, "${1}[redacted]")
	text = controlCharPattern.ReplaceAllString(text, " ")
	text = strings.TrimSpace(text)
	const maxLen = 300
	if len(text) > maxLen {
		text = text[:maxLen] + "..."
	}
	return text
}

// responseError consumes and closes resp.Body and maps the S3 error response
// to the storage.Error categories used by the other backends.
func (b *Backend) responseError(resp *http.Response) *storage.Error {
	if resp == nil {
		return errIO("s3 request failed")
	}
	defer resp.Body.Close()
	data, _ := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	code, message := parseErrorDocument(data)
	if code == "" {
		message = strings.TrimSpace(string(data))
	}
	return b.mapFailure(resp.StatusCode, code, message, resp.Header)
}

func (b *Backend) mapFailure(status int, code, message string, header http.Header) *storage.Error {
	code = strings.TrimSpace(code)
	message = strings.TrimSpace(message)
	bucketRegion := ""
	if header != nil {
		bucketRegion = strings.TrimSpace(header.Get("x-amz-bucket-region"))
	}

	isRegionCode := func(c string) bool {
		switch c {
		case "PermanentRedirect", "TemporaryRedirect", "IncorrectEndpoint",
			"IllegalLocationConstraintException", "AuthorizationHeaderMalformed",
			"InvalidRegion", "RegionNotSupported", "WrongRegion":
			return true
		}
		return false
	}
	regionMismatch := status == http.StatusMovedPermanently || status == http.StatusTemporaryRedirect ||
		status == http.StatusPermanentRedirect || isRegionCode(code) ||
		(bucketRegion != "" && !strings.EqualFold(bucketRegion, b.region) &&
			(status == http.StatusBadRequest || status == http.StatusForbidden || status == http.StatusSeeOther))
	if regionMismatch {
		if bucketRegion != "" && !strings.EqualFold(bucketRegion, b.region) {
			return errIO(fmt.Sprintf("s3 region mismatch for bucket %q: configured region %q, bucket reports region %q",
				b.bucket, b.region, bucketRegion))
		}
		if bucketRegion != "" {
			return errIO(fmt.Sprintf("s3 endpoint/region mismatch for bucket %q: configured region %q, bucket reports region %q; check endpoint and path_style",
				b.bucket, b.region, bucketRegion))
		}
		detail := code
		if detail == "" {
			detail = fmt.Sprintf("HTTP %d", status)
		}
		if sanitized := b.sanitizeMessage(message); sanitized != "" {
			detail += ": " + sanitized
		}
		return errIO(fmt.Sprintf("s3 region or endpoint mismatch for bucket %q (configured region %q): %s",
			b.bucket, b.region, detail))
	}

	switch code {
	case "NoSuchBucket":
		return errNotFound(fmt.Sprintf("s3 bucket not found: %s", b.bucket))
	case "NoSuchKey", "NotFound", "NoSuchUpload", "NoSuchVersion":
		return errNotFound("s3 object not found")
	case "InvalidAccessKeyId", "SignatureDoesNotMatch", "InvalidToken", "ExpiredToken",
		"TokenRefreshRequired", "RequestTimeTooSkewed", "InvalidClientTokenId",
		"IncompleteSignature", "MissingAuthenticationToken", "MissingSecurityHeader",
		"InvalidSecurity", "CredentialsNotSupported":
		return errAuth(fmt.Sprintf("s3 authentication failed (%s): check access key, secret key, region and system clock", code))
	case "AccessDenied", "AllAccessDisabled", "AccountProblem":
		return errForbidden(fmt.Sprintf("s3 access denied (%s) for bucket %s", code, b.bucket))
	case "SlowDown", "Throttling", "ThrottlingException", "RequestLimitExceeded", "TooManyRequests":
		return errIO(fmt.Sprintf("s3 request throttled for bucket %s (%s)", b.bucket, code))
	case "EntityTooLarge":
		return errTooLarge("s3 object is too large")
	}

	switch status {
	case http.StatusNotFound:
		return errNotFound("s3 object not found")
	case http.StatusUnauthorized:
		return errAuth("s3 authentication failed: check access key, secret key and system clock")
	case http.StatusForbidden:
		return errForbidden(fmt.Sprintf("s3 access denied for bucket %s", b.bucket))
	case http.StatusConflict, http.StatusPreconditionFailed:
		return errConflict("s3 request conflict")
	case http.StatusRequestEntityTooLarge:
		return errTooLarge("s3 object is too large")
	case http.StatusRequestTimeout, http.StatusGatewayTimeout:
		return errIO("s3 request timed out")
	case http.StatusTooManyRequests, http.StatusServiceUnavailable:
		return errIO(fmt.Sprintf("s3 service unavailable or throttled (HTTP %d)", status))
	}

	detail := fmt.Sprintf("HTTP %d", status)
	if code != "" {
		detail = fmt.Sprintf("HTTP %d %s", status, code)
	}
	if sanitized := b.sanitizeMessage(message); sanitized != "" {
		detail += ": " + sanitized
	}
	return errIO("s3 request failed: " + detail)
}
