package s3

import (
	"bytes"
	"crypto/md5"
	"encoding/base64"
	"encoding/hex"
	"encoding/xml"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
)

type mockObject struct {
	Data         []byte
	ETag         string
	LastModified time.Time
	ContentType  string
}

type mockS3 struct {
	mu        sync.Mutex
	bucket    string
	accessKey string
	secretKey string
	region    string

	requireAuth      bool
	objects          map[string]*mockObject
	pageSize         int
	batchUnsupported bool
	failCopyKeys     map[string]int
	failDeleteKeys   map[string]int
	requests         []string

	server *httptest.Server
}

func newMockS3(t *testing.T) *mockS3 {
	t.Helper()
	m := &mockS3{
		bucket:         "test-bucket",
		accessKey:      "AKIAEXAMPLEACCESSKEY",
		secretKey:      "example-secret-key/with+symbols",
		region:         "us-east-1",
		requireAuth:    true,
		objects:        map[string]*mockObject{},
		failCopyKeys:   map[string]int{},
		failDeleteKeys: map[string]int{},
	}
	m.server = httptest.NewServer(http.HandlerFunc(m.serveHTTP))
	t.Cleanup(m.server.Close)
	return m
}

func (m *mockS3) backend(t *testing.T, prefix string) *Backend {
	t.Helper()
	b, err := New(Config{
		Endpoint:  m.server.URL,
		Region:    m.region,
		Bucket:    m.bucket,
		Prefix:    prefix,
		AccessKey: m.accessKey,
		SecretKey: m.secretKey,
		PathStyle: "on",
		Timeout:   2 * time.Second,
		MaxBody:   1 << 20,
	})
	if err != nil {
		t.Fatalf("New: %v", err)
	}
	b.retryBase = time.Millisecond
	b.maxRetryWait = 20 * time.Millisecond
	b.maxAttempts = 3
	return b
}

func etagFor(data []byte) string {
	sum := md5.Sum(data)
	return `"` + hex.EncodeToString(sum[:]) + `"`
}

func (m *mockS3) putRaw(key string, data []byte) {
	m.mu.Lock()
	defer m.mu.Unlock()
	copied := append([]byte(nil), data...)
	m.objects[key] = &mockObject{
		Data:         copied,
		ETag:         etagFor(copied),
		LastModified: time.Now().UTC(),
		ContentType:  "application/octet-stream",
	}
}

func (m *mockS3) putRawAt(key string, data []byte, modified time.Time) {
	m.mu.Lock()
	defer m.mu.Unlock()
	copied := append([]byte(nil), data...)
	m.objects[key] = &mockObject{
		Data:         copied,
		ETag:         etagFor(copied),
		LastModified: modified,
		ContentType:  "application/octet-stream",
	}
}

func (m *mockS3) getRaw(key string) ([]byte, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	obj, ok := m.objects[key]
	if !ok {
		return nil, false
	}
	return append([]byte(nil), obj.Data...), true
}

func (m *mockS3) keys() []string {
	m.mu.Lock()
	defer m.mu.Unlock()
	keys := make([]string, 0, len(m.objects))
	for key := range m.objects {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func (m *mockS3) requestLines() []string {
	m.mu.Lock()
	defer m.mu.Unlock()
	return append([]string(nil), m.requests...)
}

func (m *mockS3) failCopyForever(srcKey string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.failCopyKeys[srcKey] = -1
}

func (m *mockS3) failDeleteForever(key string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.failDeleteKeys[key] = -1
}

func (m *mockS3) clearFailures() {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.failCopyKeys = map[string]int{}
	m.failDeleteKeys = map[string]int{}
}

func consumeFailure(failures map[string]int, key string) bool {
	remaining := failures[key]
	if remaining == 0 {
		return false
	}
	if remaining > 0 {
		failures[key] = remaining - 1
		if failures[key] == 0 {
			delete(failures, key)
		}
	}
	return true
}

func writeMockXML(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/xml")
	w.WriteHeader(status)
	data, err := xml.Marshal(value)
	if err == nil {
		_, _ = w.Write([]byte(xml.Header))
		_, _ = w.Write(data)
	}
}

func writeMockError(w http.ResponseWriter, status int, code, message string) {
	writeMockXML(w, status, s3ErrorDocument{Code: code, Message: message})
}

func (m *mockS3) serveHTTP(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(io.LimitReader(r.Body, 32<<20))
	r.Body = io.NopCloser(bytes.NewReader(body))
	m.mu.Lock()
	m.requests = append(m.requests, r.Method+" "+r.URL.Path+"?"+r.URL.RawQuery)
	m.mu.Unlock()

	if m.requireAuth && !m.verifyAuth(w, r, body) {
		return
	}

	bucketPrefix := "/" + m.bucket
	switch {
	case r.URL.Path == bucketPrefix || r.URL.Path == bucketPrefix+"/":
		m.serveBucket(w, r, body)
	case strings.HasPrefix(r.URL.Path, bucketPrefix+"/"):
		key := strings.TrimPrefix(r.URL.Path, bucketPrefix+"/")
		m.serveObject(w, r, key, body)
	default:
		writeMockError(w, http.StatusNotFound, "NoSuchBucket", "bucket not found")
	}
}

func (m *mockS3) serveBucket(w http.ResponseWriter, r *http.Request, body []byte) {
	q := r.URL.Query()
	switch {
	case r.Method == http.MethodHead:
		w.WriteHeader(http.StatusOK)
	case r.Method == http.MethodGet && q.Get("list-type") == "2":
		m.handleList(w, r)
	case r.Method == http.MethodPost:
		if _, ok := q["delete"]; ok {
			m.handleBatchDelete(w, r, body)
			return
		}
		writeMockError(w, http.StatusMethodNotAllowed, "MethodNotAllowed", "unsupported bucket POST")
	default:
		writeMockError(w, http.StatusMethodNotAllowed, "MethodNotAllowed", "unsupported bucket operation")
	}
}

func (m *mockS3) serveObject(w http.ResponseWriter, r *http.Request, key string, body []byte) {
	switch r.Method {
	case http.MethodPut:
		if r.Header.Get("x-amz-copy-source") != "" {
			m.handleCopy(w, r, key)
			return
		}
		m.putRaw(key, body)
		w.WriteHeader(http.StatusOK)
	case http.MethodGet, http.MethodHead:
		m.mu.Lock()
		obj, ok := m.objects[key]
		var data []byte
		var etag string
		var modified time.Time
		if ok {
			data = append([]byte(nil), obj.Data...)
			etag = obj.ETag
			modified = obj.LastModified
		}
		m.mu.Unlock()
		if !ok {
			if r.Method == http.MethodHead {
				w.WriteHeader(http.StatusNotFound)
			} else {
				writeMockError(w, http.StatusNotFound, "NoSuchKey", "The specified key does not exist.")
			}
			return
		}
		w.Header().Set("Content-Type", "application/octet-stream")
		w.Header().Set("ETag", etag)
		w.Header().Set("Last-Modified", modified.UTC().Format(http.TimeFormat))
		w.Header().Set("Content-Length", strconv.Itoa(len(data)))
		w.WriteHeader(http.StatusOK)
		if r.Method != http.MethodHead {
			_, _ = w.Write(data)
		}
	case http.MethodDelete:
		m.mu.Lock()
		if consumeFailure(m.failDeleteKeys, key) {
			m.mu.Unlock()
			writeMockError(w, http.StatusInternalServerError, "InternalError", "injected delete failure")
			return
		}
		delete(m.objects, key)
		m.mu.Unlock()
		w.WriteHeader(http.StatusNoContent)
	default:
		writeMockError(w, http.StatusMethodNotAllowed, "MethodNotAllowed", "unsupported object operation")
	}
}

func (m *mockS3) handleCopy(w http.ResponseWriter, r *http.Request, dstKey string) {
	copySource := r.Header.Get("x-amz-copy-source")
	if !strings.HasPrefix(copySource, "/") {
		writeMockError(w, http.StatusBadRequest, "InvalidArgument", "copy source must start with /")
		return
	}
	trimmed := strings.TrimPrefix(copySource, "/")
	slash := strings.Index(trimmed, "/")
	if slash < 0 {
		writeMockError(w, http.StatusBadRequest, "InvalidArgument", "invalid copy source")
		return
	}
	srcBucket := trimmed[:slash]
	encodedKey := trimmed[slash+1:]
	if srcBucket != m.bucket {
		writeMockError(w, http.StatusNotFound, "NoSuchBucket", "source bucket not found")
		return
	}
	srcKey, err := url.PathUnescape(encodedKey)
	if err != nil || uriEncode(srcKey, false) != encodedKey {
		writeMockError(w, http.StatusBadRequest, "InvalidArgument", "copy source is not canonically encoded")
		return
	}
	m.mu.Lock()
	if consumeFailure(m.failCopyKeys, srcKey) {
		m.mu.Unlock()
		writeMockError(w, http.StatusInternalServerError, "InternalError", "injected copy failure")
		return
	}
	src, ok := m.objects[srcKey]
	if !ok {
		m.mu.Unlock()
		writeMockError(w, http.StatusNotFound, "NoSuchKey", "The specified key does not exist.")
		return
	}
	copied := append([]byte(nil), src.Data...)
	dst := &mockObject{
		Data:         copied,
		ETag:         etagFor(copied),
		LastModified: time.Now().UTC(),
		ContentType:  src.ContentType,
	}
	m.objects[dstKey] = dst
	etag := dst.ETag
	modified := dst.LastModified
	m.mu.Unlock()
	writeMockXML(w, http.StatusOK, copyObjectResult{
		ETag:         etag,
		LastModified: modified.UTC().Format(time.RFC3339Nano),
	})
}

func (m *mockS3) handleBatchDelete(w http.ResponseWriter, r *http.Request, body []byte) {
	m.mu.Lock()
	unsupported := m.batchUnsupported
	m.mu.Unlock()
	if unsupported {
		writeMockError(w, http.StatusNotImplemented, "NotImplemented", "DeleteObjects is not implemented")
		return
	}
	sum := md5.Sum(body)
	expectedDigest := base64.StdEncoding.EncodeToString(sum[:])
	if got := r.Header.Get("Content-MD5"); got == "" || got != expectedDigest {
		writeMockError(w, http.StatusBadRequest, "InvalidDigest", "Content-MD5 header is missing or incorrect")
		return
	}
	var doc deleteRequestXML
	if err := xml.Unmarshal(body, &doc); err != nil || len(doc.Objects) == 0 {
		writeMockError(w, http.StatusBadRequest, "MalformedXML", "invalid delete request")
		return
	}
	if len(doc.Objects) > 1000 {
		writeMockError(w, http.StatusBadRequest, "MalformedXML", "more than 1000 keys in one delete request")
		return
	}
	result := deleteResultXML{}
	m.mu.Lock()
	for _, obj := range doc.Objects {
		delete(m.objects, obj.Key)
		result.Deleted = append(result.Deleted, deleteDeletedXML{Key: obj.Key})
	}
	m.mu.Unlock()
	writeMockXML(w, http.StatusOK, result)
}

type mockListItem struct {
	sortKey string
	isDir   bool
	prefix  string
	object  listObject
}

func (m *mockS3) handleList(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	prefix := q.Get("prefix")
	delimiter := q.Get("delimiter")
	token := q.Get("continuation-token")
	maxKeys := 1000
	if raw := q.Get("max-keys"); raw != "" {
		if parsed, err := strconv.Atoi(raw); err == nil && parsed > 0 {
			maxKeys = parsed
		}
	}

	m.mu.Lock()
	limit := maxKeys
	if m.pageSize > 0 && m.pageSize < limit {
		limit = m.pageSize
	}
	keys := make([]string, 0, len(m.objects))
	for key := range m.objects {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	items := make([]mockListItem, 0)
	seenPrefix := map[string]bool{}
	for _, key := range keys {
		if !strings.HasPrefix(key, prefix) {
			continue
		}
		rest := key[len(prefix):]
		if delimiter != "" {
			if index := strings.Index(rest, delimiter); index >= 0 {
				cp := prefix + rest[:index+len(delimiter)]
				if !seenPrefix[cp] {
					seenPrefix[cp] = true
					items = append(items, mockListItem{sortKey: cp, isDir: true, prefix: cp})
				}
				continue
			}
		}
		obj := m.objects[key]
		items = append(items, mockListItem{
			sortKey: key,
			object: listObject{
				Key:          key,
				LastModified: obj.LastModified.UTC().Format(time.RFC3339Nano),
				ETag:         obj.ETag,
				Size:         int64(len(obj.Data)),
			},
		})
	}
	m.mu.Unlock()
	sort.Slice(items, func(i, j int) bool { return items[i].sortKey < items[j].sortKey })

	start := 0
	if token != "" {
		if parsed, err := strconv.Atoi(token); err == nil && parsed >= 0 && parsed <= len(items) {
			start = parsed
		}
	}
	end := start + limit
	if end > len(items) {
		end = len(items)
	}
	truncated := end < len(items)
	result := listBucketResult{
		Name:        m.bucket,
		Prefix:      prefix,
		IsTruncated: truncated,
	}
	for _, item := range items[start:end] {
		if item.isDir {
			result.CommonPrefixes = append(result.CommonPrefixes, commonPrefix{Prefix: item.prefix})
		} else {
			result.Contents = append(result.Contents, item.object)
		}
	}
	if truncated {
		result.NextContinuationToken = strconv.Itoa(end)
	}
	writeMockXML(w, http.StatusOK, result)
}

func (m *mockS3) verifyAuth(w http.ResponseWriter, r *http.Request, body []byte) bool {
	const algorithm = "AWS4-HMAC-SHA256 "
	auth := r.Header.Get("Authorization")
	if !strings.HasPrefix(auth, algorithm) {
		writeMockError(w, http.StatusForbidden, "AccessDenied", "missing Authorization header")
		return false
	}
	fields := map[string]string{}
	for _, part := range strings.Split(strings.TrimPrefix(auth, algorithm), ",") {
		part = strings.TrimSpace(part)
		index := strings.Index(part, "=")
		if index < 0 {
			continue
		}
		fields[part[:index]] = part[index+1:]
	}
	credential := fields["Credential"]
	signedHeaders := fields["SignedHeaders"]
	signature := fields["Signature"]
	credParts := strings.SplitN(credential, "/", 5)
	if len(credParts) != 5 || signedHeaders == "" || signature == "" {
		writeMockError(w, http.StatusBadRequest, "AuthorizationHeaderMalformed", "malformed Authorization header")
		return false
	}
	if credParts[0] != m.accessKey {
		writeMockError(w, http.StatusForbidden, "InvalidAccessKeyId", "unknown access key id "+credParts[0])
		return false
	}
	if credParts[2] != m.region {
		w.Header().Set("x-amz-bucket-region", m.region)
		writeMockError(w, http.StatusBadRequest, "AuthorizationHeaderMalformed",
			"the region "+credParts[2]+" is wrong; expecting "+m.region)
		return false
	}
	amzDate := r.Header.Get("X-Amz-Date")
	if len(amzDate) < 8 || credParts[1] != amzDate[:8] {
		writeMockError(w, http.StatusForbidden, "SignatureDoesNotMatch", "credential date does not match x-amz-date")
		return false
	}
	payloadHash := r.Header.Get("X-Amz-Content-Sha256")
	if payloadHash != sha256Hex(body) {
		writeMockError(w, http.StatusBadRequest, "XAmzContentSHA256Mismatch", "payload hash mismatch")
		return false
	}
	signedList := strings.Split(signedHeaders, ";")
	signedSet := map[string]bool{}
	for _, name := range signedList {
		signedSet[name] = true
	}
	if !signedSet["host"] {
		writeMockError(w, http.StatusForbidden, "SignatureDoesNotMatch", "host is not signed")
		return false
	}
	for name := range r.Header {
		lower := strings.ToLower(name)
		if strings.HasPrefix(lower, "x-amz-") || lower == "content-md5" {
			if !signedSet[lower] {
				writeMockError(w, http.StatusForbidden, "SignatureDoesNotMatch", "header is not signed: "+lower)
				return false
			}
		}
	}
	headers := map[string]string{}
	for _, name := range signedList {
		if name == "host" {
			headers["host"] = strings.ToLower(r.Host)
			continue
		}
		values := r.Header.Values(name)
		if len(values) == 0 {
			writeMockError(w, http.StatusForbidden, "SignatureDoesNotMatch", "signed header is missing: "+name)
			return false
		}
		headers[name] = strings.Join(values, ",")
	}
	canonicalURI := r.URL.EscapedPath()
	if canonicalURI == "" {
		canonicalURI = "/"
	}
	canonical, _ := canonicalRequest(r.Method, canonicalURI, canonicalQueryString(r.URL.Query()), payloadHash, headers)
	scope := credParts[1] + "/" + credParts[2] + "/" + credParts[3] + "/" + credParts[4]
	stringToSign := buildStringToSign(amzDate, scope, canonical)
	signingKey := deriveSigningKey(m.secretKey, credParts[1], credParts[2], credParts[3])
	expected := signHMAC(signingKey, stringToSign)
	if expected != signature {
		writeMockError(w, http.StatusForbidden, "SignatureDoesNotMatch",
			"signature mismatch for access key "+credParts[0]+" using secret "+m.secretKey)
		return false
	}
	return true
}
