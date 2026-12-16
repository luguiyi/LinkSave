package s3

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"net/http"
	"net/url"
	"sort"
	"strings"
	"time"
)

const (
	sigV4Algorithm     = "AWS4-HMAC-SHA256"
	sigV4Service       = "s3"
	sigV4Terminator    = "aws4_request"
	emptyPayloadSHA256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	amzDateFormat      = "20060102T150405Z"
)

// uriEncode implements RFC 3986 percent-encoding as required by AWS SigV4:
// only unreserved characters (A-Z a-z 0-9 - _ . ~) pass through, bytes are
// encoded with uppercase hex, and '/' is preserved only when encodeSlash is
// false. The input is UTF-8 bytes.
func uriEncode(value string, encodeSlash bool) string {
	const hexDigits = "0123456789ABCDEF"
	var b strings.Builder
	b.Grow(len(value))
	for i := 0; i < len(value); i++ {
		c := value[i]
		switch {
		case (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') ||
			(c >= '0' && c <= '9') || c == '-' || c == '_' || c == '.' || c == '~':
			b.WriteByte(c)
		case c == '/' && !encodeSlash:
			b.WriteByte('/')
		default:
			b.WriteByte('%')
			b.WriteByte(hexDigits[c>>4])
			b.WriteByte(hexDigits[c&0x0f])
		}
	}
	return b.String()
}

// canonicalQueryString encodes query parameters by RFC 3986, sorts by encoded
// name and then encoded value, and joins them with '&'.
func canonicalQueryString(values url.Values) string {
	if len(values) == 0 {
		return ""
	}
	type pair struct{ key, value string }
	pairs := make([]pair, 0, len(values))
	for key, list := range values {
		encodedKey := uriEncode(key, true)
		if len(list) == 0 {
			pairs = append(pairs, pair{encodedKey, ""})
			continue
		}
		for _, value := range list {
			pairs = append(pairs, pair{encodedKey, uriEncode(value, true)})
		}
	}
	sort.Slice(pairs, func(i, j int) bool {
		if pairs[i].key != pairs[j].key {
			return pairs[i].key < pairs[j].key
		}
		return pairs[i].value < pairs[j].value
	})
	var b strings.Builder
	for i, p := range pairs {
		if i > 0 {
			b.WriteByte('&')
		}
		b.WriteString(p.key)
		b.WriteByte('=')
		b.WriteString(p.value)
	}
	return b.String()
}

func normalizeHeaderValue(value string) string {
	return strings.Join(strings.Fields(value), " ")
}

// canonicalRequest builds the SigV4 canonical request and returns it together
// with the sorted semicolon-separated SignedHeaders list. headers must contain
// the headers to be signed keyed by lowercase name (including "host").
func canonicalRequest(method, canonicalURI, canonicalQuery, payloadHash string, headers map[string]string) (string, string) {
	names := make([]string, 0, len(headers))
	for name := range headers {
		names = append(names, strings.ToLower(name))
	}
	sort.Strings(names)
	var canonicalHeaders strings.Builder
	for _, name := range names {
		value := headers[name]
		// Callers may pass a non-lowercase key in tests.
		if _, ok := headers[name]; !ok {
			for original, originalValue := range headers {
				if strings.ToLower(original) == name {
					value = originalValue
					break
				}
			}
		}
		canonicalHeaders.WriteString(name)
		canonicalHeaders.WriteByte(':')
		canonicalHeaders.WriteString(normalizeHeaderValue(value))
		canonicalHeaders.WriteByte('\n')
	}
	signedHeaders := strings.Join(names, ";")
	canonical := method + "\n" +
		canonicalURI + "\n" +
		canonicalQuery + "\n" +
		canonicalHeaders.String() + "\n" +
		signedHeaders + "\n" +
		payloadHash
	return canonical, signedHeaders
}

func sha256Hex(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

func hmacSHA256(key, data []byte) []byte {
	mac := hmac.New(sha256.New, key)
	mac.Write(data)
	return mac.Sum(nil)
}

func credentialScope(date, region, service string) string {
	return date + "/" + region + "/" + service + "/" + sigV4Terminator
}

// buildStringToSign creates the SigV4 StringToSign document.
func buildStringToSign(amzDate, scope, canonicalRequestText string) string {
	return sigV4Algorithm + "\n" +
		amzDate + "\n" +
		scope + "\n" +
		sha256Hex([]byte(canonicalRequestText))
}

// deriveSigningKey derives the SigV4 signing key:
// HMAC(HMAC(HMAC(HMAC("AWS4"+secret, date), region), service), "aws4_request").
func deriveSigningKey(secret, date, region, service string) []byte {
	kDate := hmacSHA256([]byte("AWS4"+secret), []byte(date))
	kRegion := hmacSHA256(kDate, []byte(region))
	kService := hmacSHA256(kRegion, []byte(service))
	return hmacSHA256(kService, []byte(sigV4Terminator))
}

func signHMAC(signingKey []byte, stringToSign string) string {
	return hex.EncodeToString(hmacSHA256(signingKey, []byte(stringToSign)))
}

// signRequest adds x-amz-date, x-amz-content-sha256, the optional security
// token and the Authorization header to req. All x-amz-* headers currently on
// the request (for example x-amz-copy-source), content-md5 and content-type
// are included in SignedHeaders.
func signRequest(req *http.Request, payloadHash, accessKey, secretKey, sessionToken, region string, now time.Time) {
	amzDate := now.UTC().Format(amzDateFormat)
	date := amzDate[:8]
	req.Header.Set("X-Amz-Date", amzDate)
	req.Header.Set("X-Amz-Content-Sha256", payloadHash)
	if sessionToken != "" {
		req.Header.Set("X-Amz-Security-Token", sessionToken)
	}

	host := req.Host
	if host == "" {
		host = req.URL.Host
	}
	host = strings.ToLower(host)
	headers := map[string]string{"host": host}
	for name, values := range req.Header {
		lower := strings.ToLower(name)
		switch lower {
		case "authorization", "user-agent", "accept-encoding", "content-length",
			"connection", "transfer-encoding", "expect", "host":
			continue
		}
		headers[lower] = strings.Join(values, ",")
	}

	canonicalURI := req.URL.EscapedPath()
	if canonicalURI == "" {
		canonicalURI = "/"
	}
	queryValues, err := url.ParseQuery(req.URL.RawQuery)
	if err != nil {
		// Our callers always build already-canonical queries; fall back to the
		// raw string if something external supplied a malformed query.
		queryValues = nil
	}
	canonicalQuery := canonicalQueryString(queryValues)

	canonical, signedHeaders := canonicalRequest(req.Method, canonicalURI, canonicalQuery, payloadHash, headers)
	scope := credentialScope(date, region, sigV4Service)
	stringToSign := buildStringToSign(amzDate, scope, canonical)
	signingKey := deriveSigningKey(secretKey, date, region, sigV4Service)
	signature := signHMAC(signingKey, stringToSign)
	req.Header.Set("Authorization", fmt.Sprintf("%s Credential=%s/%s,SignedHeaders=%s,Signature=%s",
		sigV4Algorithm, accessKey, scope, signedHeaders, signature))
}

// copySourceHeader encodes the x-amz-copy-source value "/bucket/key" with
// RFC 3986 path-segment encoding while preserving '/' separators.
func (b *Backend) copySourceHeader(key string) string {
	return "/" + uriEncode(b.bucket, true) + "/" + uriEncode(key, false)
}
