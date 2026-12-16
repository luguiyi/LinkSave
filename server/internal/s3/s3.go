// Package s3 implements a small, root-confined S3-compatible object store
// client for the server's web console. It intentionally uses only the Go
// standard library (net/http, encoding/xml and a small self-contained AWS
// Signature Version 4 implementation) so no AWS SDK is pulled into the binary.
package s3

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
	"unicode"

	"github.com/luguiyi/linksave-server/internal/storage"
)

// Config describes one S3 backend. Prefix is the key prefix that contains
// layout.json (the CLI's remote_root); an empty prefix means the bucket root.
type Config struct {
	Endpoint     string
	Region       string
	Bucket       string
	Prefix       string
	AccessKey    string
	SecretKey    string
	SessionToken string
	PathStyle    string // "auto" (default), "on", or "off"
	Timeout      time.Duration
	MaxBody      int64
}

// Backend is an S3-compatible storage backend confined to Endpoint/Bucket/Prefix.
type Backend struct {
	endpoint     *url.URL
	region       string
	bucket       string
	prefix       string
	accessKey    string
	secretKey    string
	sessionToken string
	pathStyle    bool
	client       *http.Client
	timeout      time.Duration
	maxBody      int64

	// mu serializes mutating operations and allows concurrent reads. It also
	// protects the pending MoveTree journal.
	mu           sync.RWMutex
	pendingMoves map[string]*pendingTreeMove
	pendingFiles map[string]*pendingFileMove

	// batchDeleteUnsupported is set when the service rejects DeleteObjects so
	// later RemoveTree calls go straight to individual DELETE requests.
	batchDeleteUnsupported bool

	// Test hooks (immutable during normal operation).
	now          func() time.Time
	retryBase    time.Duration
	maxAttempts  int
	maxRetryWait time.Duration
}

// New validates cfg and returns a client. It performs no network I/O.
func New(cfg Config) (*Backend, error) {
	rawEndpoint := strings.TrimSpace(cfg.Endpoint)
	if rawEndpoint == "" {
		return nil, errors.New("s3 endpoint is required")
	}
	parsed, err := url.Parse(rawEndpoint)
	if err != nil {
		return nil, fmt.Errorf("parse s3 endpoint: %w", err)
	}
	if parsed.Scheme != "http" && parsed.Scheme != "https" {
		return nil, errors.New("s3 endpoint must use http or https")
	}
	if parsed.Host == "" {
		return nil, errors.New("s3 endpoint has no host")
	}
	if parsed.User != nil {
		return nil, errors.New("s3 endpoint must not contain credentials")
	}
	if parsed.RawQuery != "" || parsed.ForceQuery || parsed.Fragment != "" {
		return nil, errors.New("s3 endpoint must not contain a query or fragment")
	}
	if parsed.Path != "" && parsed.Path != "/" {
		return nil, errors.New("s3 endpoint must not contain a path")
	}
	if parsed.Opaque != "" {
		return nil, errors.New("s3 endpoint is invalid")
	}
	host := strings.ToLower(parsed.Host)
	for _, r := range host {
		if r == 0 || unicode.IsControl(r) || unicode.IsSpace(r) {
			return nil, errors.New("s3 endpoint host is invalid")
		}
	}
	endpoint := &url.URL{Scheme: strings.ToLower(parsed.Scheme), Host: host}

	region := strings.TrimSpace(cfg.Region)
	if region == "" {
		return nil, errors.New("s3 region is required")
	}
	for _, r := range region {
		if r == 0 || unicode.IsControl(r) || unicode.IsSpace(r) || r == '/' {
			return nil, errors.New("s3 region is invalid")
		}
	}

	bucket := strings.TrimSpace(cfg.Bucket)
	if bucket == "" {
		return nil, errors.New("s3 bucket is required")
	}
	if bucket == "." || bucket == ".." || strings.ContainsAny(bucket, `/\`) {
		return nil, errors.New("s3 bucket is invalid")
	}
	for _, r := range bucket {
		if r == 0 || unicode.IsControl(r) || unicode.IsSpace(r) {
			return nil, errors.New("s3 bucket is invalid")
		}
	}

	prefix, err := normalizePrefix(cfg.Prefix)
	if err != nil {
		return nil, err
	}

	accessKey := strings.TrimSpace(cfg.AccessKey)
	if accessKey == "" {
		return nil, errors.New("s3 access_key is required")
	}
	secretKey := cfg.SecretKey
	if strings.TrimSpace(secretKey) == "" {
		return nil, errors.New("s3 secret_key is required")
	}

	style := strings.ToLower(strings.TrimSpace(cfg.PathStyle))
	if style == "" {
		style = "auto"
	}
	var usePathStyle bool
	switch style {
	case "auto":
		usePathStyle = !awsVirtualHostEligible(parsed.Hostname())
	case "on":
		usePathStyle = true
	case "off":
		usePathStyle = false
	default:
		return nil, errors.New("s3 path_style must be one of auto, on, off")
	}

	timeout := cfg.Timeout
	if timeout <= 0 {
		timeout = 30 * time.Second
	}
	maxBody := cfg.MaxBody
	if maxBody <= 0 {
		maxBody = 64 << 20
	}

	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.MaxIdleConns = 32
	transport.MaxIdleConnsPerHost = 8
	client := &http.Client{
		Transport: transport,
		// Refuse automatic redirects: S3 region/endpoint redirects are
		// reported to the caller instead of leaking signed requests to another
		// host. Per-request timeouts come from context deadlines.
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}

	return &Backend{
		endpoint:     endpoint,
		region:       region,
		bucket:       bucket,
		prefix:       prefix,
		accessKey:    accessKey,
		secretKey:    secretKey,
		sessionToken: cfg.SessionToken,
		pathStyle:    usePathStyle,
		client:       client,
		timeout:      timeout,
		maxBody:      maxBody,
		pendingMoves: map[string]*pendingTreeMove{},
		pendingFiles: map[string]*pendingFileMove{},
		now:          time.Now,
		retryBase:    100 * time.Millisecond,
		maxAttempts:  3,
		maxRetryWait: 5 * time.Second,
	}, nil
}

// awsVirtualHostEligible reports whether auto path-style selection should use
// virtual-hosted-style addressing for hostname.
func awsVirtualHostEligible(hostname string) bool {
	name := strings.ToLower(strings.TrimSuffix(hostname, "."))
	if name == "" || name == "localhost" || strings.HasSuffix(name, ".localhost") {
		return false
	}
	if ip := net.ParseIP(name); ip != nil {
		return false
	}
	return name == "amazonaws.com" || strings.HasSuffix(name, ".amazonaws.com")
}

func normalizePrefix(raw string) (string, error) {
	value := strings.TrimSpace(raw)
	if value == "" {
		return "", nil
	}
	for _, r := range value {
		if r == 0 || unicode.IsControl(r) {
			return "", errors.New("s3 prefix contains a control character")
		}
		if r == '\\' {
			return "", errors.New("s3 prefix must use forward slashes")
		}
	}
	parts := strings.Split(value, "/")
	clean := make([]string, 0, len(parts))
	for _, part := range parts {
		switch part {
		case "":
			continue
		case ".", "..":
			return "", errors.New("s3 prefix contains a traversal segment")
		}
		clean = append(clean, part)
	}
	return strings.Join(clean, "/"), nil
}

// Root returns a credential-free s3:// identifier for logs and diagnostics.
func (b *Backend) Root() string {
	if b.prefix == "" {
		return "s3://" + b.bucket
	}
	return "s3://" + b.bucket + "/" + b.prefix
}

// MaxBody returns the configured per-object limit.
func (b *Backend) MaxBody() int64 { return b.maxBody }

// Prefix returns the normalized key prefix.
func (b *Backend) Prefix() string { return b.prefix }

// Bucket returns the configured bucket name.
func (b *Backend) Bucket() string { return b.bucket }

// Region returns the configured signing region.
func (b *Backend) Region() string { return b.region }

// Endpoint returns the credential-free endpoint (scheme://host[:port]).
func (b *Backend) Endpoint() string { return b.endpoint.String() }

// keyFor maps a validated relative path to its full object key. rel=="" maps
// to the prefix itself (not a valid object key when prefix is empty).
func (b *Backend) keyFor(rel string) string {
	if rel == "" {
		return b.prefix
	}
	if b.prefix == "" {
		return rel
	}
	return b.prefix + "/" + rel
}

// dirKey returns the trailing-slash key prefix representing directory rel.
func (b *Backend) dirKey(rel string) string {
	if rel == "" {
		if b.prefix == "" {
			return ""
		}
		return b.prefix + "/"
	}
	return b.keyFor(rel) + "/"
}

// cleanRel validates a slash-separated relative object path using the same
// rules as the WebDAV backend: no absolute paths, no empty or traversal
// segments, no backslashes and no control characters.
func cleanRel(rel string) (string, *storage.Error) {
	rel = strings.TrimSpace(rel)
	if rel == "" {
		return "", nil
	}
	if strings.HasPrefix(rel, "/") || strings.HasPrefix(rel, `\`) {
		return "", errBadPath("object path must be relative")
	}
	for _, r := range rel {
		if r == 0 || unicode.IsControl(r) {
			return "", errBadPath("object path contains a control character")
		}
	}
	parts := strings.Split(rel, "/")
	for _, part := range parts {
		if part == "" || part == "." || part == ".." {
			return "", errBadPath("object path contains an empty or traversal segment")
		}
		if strings.Contains(part, `\`) {
			return "", errBadPath("object path must use forward slashes")
		}
	}
	return strings.Join(parts, "/"), nil
}

// newObjectURL builds the wire URL and canonical URI for key. When bucketLevel
// is true, key is ignored and the request targets the bucket root (used for
// HeadBucket and ListObjectsV2); otherwise key must be non-empty.
func (b *Backend) newObjectURL(key string, bucketLevel bool) (*url.URL, string) {
	u := &url.URL{Scheme: b.endpoint.Scheme}
	var decodedPath, encodedPath string
	if b.pathStyle {
		u.Host = b.endpoint.Host
		encodedBucket := uriEncode(b.bucket, true)
		if bucketLevel {
			encodedPath = "/" + encodedBucket
			decodedPath = "/" + b.bucket
		} else {
			encodedPath = "/" + encodedBucket + "/" + uriEncode(key, false)
			decodedPath = "/" + b.bucket + "/" + key
		}
	} else {
		u.Host = b.bucket + "." + b.endpoint.Host
		if bucketLevel {
			encodedPath = "/"
			decodedPath = "/"
		} else {
			encodedPath = "/" + uriEncode(key, false)
			decodedPath = "/" + key
		}
	}
	u.Path = decodedPath
	u.RawPath = encodedPath
	return u, encodedPath
}

// HeadBucket performs a lightweight connectivity/permission probe.
func (b *Backend) HeadBucket(ctx context.Context) *storage.Error {
	resp, err := b.do(ctx, http.MethodHead, "", true, nil, nil, nil)
	if err != nil {
		return err
	}
	if resp.StatusCode != http.StatusOK {
		return b.responseError(resp)
	}
	resp.Body.Close()
	return nil
}
