package main

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"log"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync/atomic"
	"testing"

	links3 "github.com/luguiyi/linksave-server/internal/s3"
)

func writeLibrariesFile(t *testing.T, body string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "libraries.json")
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

func testSHA256Hex(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

func testHMAC(key, data []byte) []byte {
	mac := hmac.New(sha256.New, key)
	mac.Write(data)
	return mac.Sum(nil)
}

// verifyProbeRequest independently recomputes the SigV4 signature for a
// bodyless bucket HEAD request (HeadBucket).
func verifyProbeRequest(r *http.Request, accessKey, secretKey, region string) bool {
	const algorithm = "AWS4-HMAC-SHA256 "
	auth := r.Header.Get("Authorization")
	if !strings.HasPrefix(auth, algorithm) {
		return false
	}
	fields := map[string]string{}
	for _, part := range strings.Split(strings.TrimPrefix(auth, algorithm), ",") {
		part = strings.TrimSpace(part)
		if index := strings.Index(part, "="); index >= 0 {
			fields[part[:index]] = part[index+1:]
		}
	}
	credential := fields["Credential"]
	creds := strings.SplitN(credential, "/", 5)
	if len(creds) != 5 || creds[0] != accessKey || creds[2] != region || creds[3] != "s3" || creds[4] != "aws4_request" {
		return false
	}
	amzDate := r.Header.Get("X-Amz-Date")
	if len(amzDate) < 8 || creds[1] != amzDate[:8] {
		return false
	}
	payloadHash := r.Header.Get("X-Amz-Content-Sha256")
	if payloadHash != testSHA256Hex(nil) {
		return false
	}
	signedHeaders := fields["SignedHeaders"]
	signedList := strings.Split(signedHeaders, ";")
	sortedList := append([]string(nil), signedList...)
	sort.Strings(sortedList)
	if strings.Join(sortedList, ";") != signedHeaders {
		return false
	}
	var canonicalHeaders strings.Builder
	for _, name := range sortedList {
		value := ""
		if name == "host" {
			value = strings.ToLower(r.Host)
		} else {
			values := r.Header.Values(name)
			if len(values) == 0 {
				return false
			}
			value = strings.Join(values, ",")
		}
		canonicalHeaders.WriteString(name)
		canonicalHeaders.WriteByte(':')
		canonicalHeaders.WriteString(strings.Join(strings.Fields(value), " "))
		canonicalHeaders.WriteByte('\n')
	}
	canonicalURI := r.URL.EscapedPath()
	if canonicalURI == "" {
		canonicalURI = "/"
	}
	canonical := r.Method + "\n" + canonicalURI + "\n\n" + canonicalHeaders.String() + "\n" +
		signedHeaders + "\n" + payloadHash
	scope := creds[1] + "/" + creds[2] + "/" + creds[3] + "/" + creds[4]
	stringToSign := "AWS4-HMAC-SHA256\n" + amzDate + "\n" + scope + "\n" + testSHA256Hex([]byte(canonical))
	kDate := testHMAC([]byte("AWS4"+secretKey), []byte(creds[1]))
	kRegion := testHMAC(kDate, []byte(creds[2]))
	kService := testHMAC(kRegion, []byte(creds[3]))
	kSigning := testHMAC(kService, []byte(creds[4]))
	expected := hex.EncodeToString(testHMAC(kSigning, []byte(stringToSign)))
	return expected == fields["Signature"]
}

func newAuthProbeServer(t *testing.T, accessKey, secretKey, region string) (*httptest.Server, *int32) {
	t.Helper()
	var calls int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(&calls, 1)
		if r.Method == http.MethodHead && r.URL.Path == "/saves" &&
			verifyProbeRequest(r, accessKey, secretKey, region) {
			w.WriteHeader(http.StatusOK)
			return
		}
		w.WriteHeader(http.StatusForbidden)
	}))
	t.Cleanup(server.Close)
	return server, &calls
}

func TestLoadS3BackendConfigAndWebDAVRegression(t *testing.T) {
	t.Setenv("TEST_S3_SECRET", "env-secret-value")
	t.Setenv("TEST_DAV_PASSWORD_ENV", "dav-env-password")
	body := `{"libraries":[
		{"id":"dav1","name":"DAV One","kind":"webdav","url":"https://dav.example/dav","username":"davuser","password":"dav-config-password","password_env":"TEST_DAV_PASSWORD_ENV","timeout_seconds":17},
		{"id":"r2","name":"Cloudflare R2","kind":"s3","endpoint":"http://127.0.0.1:1","region":"auto","bucket":"saves","prefix":"/linksave/","access_key":"AKIA123","secret_key":"fallback-secret","secret_key_env":"TEST_S3_SECRET","path_style":"auto","timeout_seconds":23,"read_only":true,"index":"off"}
	]}`
	path := writeLibrariesFile(t, body)
	backends, indexes, err := loadWebBackends(path, "", 64<<20, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		for _, index := range indexes {
			_ = index.Close()
		}
	}()
	if len(backends) != 2 || len(indexes) != 0 {
		t.Fatalf("backends=%d indexes=%d", len(backends), len(indexes))
	}

	dav := backends[0]
	if dav.ID != "dav1" || dav.Kind != "webdav" || dav.Name != "DAV One" || dav.ReadOnly || dav.AdminOnly {
		t.Fatalf("webdav regression backend=%+v", dav)
	}
	if dav.URL != "https://dav.example/dav" || dav.Username != "davuser" ||
		dav.Password != "dav-config-password" || dav.PasswordEnv != "TEST_DAV_PASSWORD_ENV" ||
		dav.TimeoutSeconds != 17 || dav.Backend == nil {
		t.Fatalf("webdav metadata changed: %+v", dav)
	}

	s3cfg := backends[1]
	if s3cfg.ID != "r2" || s3cfg.Kind != "s3" || s3cfg.Name != "Cloudflare R2" ||
		!s3cfg.ReadOnly || !s3cfg.AdminOnly || s3cfg.Backend == nil {
		t.Fatalf("s3 backend config=%+v", s3cfg)
	}
	if s3cfg.Backend.Root() != "s3://saves/linksave" || s3cfg.Backend.MaxBody() != 64<<20 {
		t.Fatalf("s3 root=%q maxBody=%d", s3cfg.Backend.Root(), s3cfg.Backend.MaxBody())
	}
	if s3cfg.Endpoint != "http://127.0.0.1:1" || s3cfg.Region != "auto" ||
		s3cfg.Bucket != "saves" || s3cfg.Prefix != "/linksave/" ||
		s3cfg.AccessKey != "AKIA123" || s3cfg.SecretKey != "fallback-secret" ||
		s3cfg.SecretKeyEnv != "TEST_S3_SECRET" || s3cfg.PathStyle != "auto" {
		t.Fatalf("s3 metadata=%+v", s3cfg)
	}
	if s3cfg.TimeoutSeconds != 23 || s3cfg.IndexConfig != "off" || s3cfg.IndexPath != "" || s3cfg.Index != nil {
		t.Fatalf("s3 index/timeout metadata=%+v", s3cfg)
	}
	backend, ok := s3cfg.Backend.(*links3.Backend)
	if !ok {
		t.Fatalf("s3 backend type = %T", s3cfg.Backend)
	}
	if backend.Prefix() != "linksave" || backend.Bucket() != "saves" || backend.Region() != "auto" {
		t.Fatalf("backend accessors prefix=%q bucket=%q region=%q", backend.Prefix(), backend.Bucket(), backend.Region())
	}
}

func TestLoadS3SecretEnvPrecedenceAndAccessKeyEnv(t *testing.T) {
	t.Setenv("TEST_S3_ENV_SECRET", "env-secret-value")
	probeEnv, _ := newAuthProbeServer(t, "AKIA123", "env-secret-value", "us-east-1")
	body := fmt.Sprintf(`{"libraries":[{"id":"r2","kind":"s3","endpoint":%q,"region":"us-east-1","bucket":"saves","access_key":"AKIA123","secret_key":"config-secret-value","secret_key_env":"TEST_S3_ENV_SECRET","path_style":"on"}]}`, probeEnv.URL)
	path := writeLibrariesFile(t, body)
	backends, indexes, err := loadWebBackends(path, "", 1<<20, nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, index := range indexes {
		_ = index.Close()
	}
	backend, ok := backends[0].Backend.(*links3.Backend)
	if !ok {
		t.Fatalf("backend type %T", backends[0].Backend)
	}
	if headErr := backend.HeadBucket(context.Background()); headErr != nil {
		t.Fatalf("env secret was not used for signing: %+v", headErr)
	}

	// When secret_key_env is unset, secret_key is used as fallback.
	probeConfig, _ := newAuthProbeServer(t, "AKIA123", "config-secret-value", "us-east-1")
	body = fmt.Sprintf(`{"libraries":[{"id":"r2","kind":"s3","endpoint":%q,"region":"us-east-1","bucket":"saves","access_key":"AKIA123","secret_key":"config-secret-value","secret_key_env":"TEST_S3_DEFINITELY_UNSET_ENV","path_style":"on"}]}`, probeConfig.URL)
	path = writeLibrariesFile(t, body)
	backends, indexes, err = loadWebBackends(path, "", 1<<20, nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, index := range indexes {
		_ = index.Close()
	}
	backend, ok = backends[0].Backend.(*links3.Backend)
	if !ok {
		t.Fatalf("backend type %T", backends[0].Backend)
	}
	if headErr := backend.HeadBucket(context.Background()); headErr != nil {
		t.Fatalf("secret_key fallback was not used: %+v", headErr)
	}

	// Both missing must fail at startup with the library id and field name, and
	// without echoing secret material.
	body = `{"libraries":[{"id":"nosecret","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"saves","access_key":"AKIA123","secret_key_env":"TEST_S3_DEFINITELY_UNSET_ENV"}]}`
	path = writeLibrariesFile(t, body)
	if _, _, err := loadWebBackends(path, "", 1<<20, nil); err == nil {
		t.Fatal("missing secret must fail")
	} else if !strings.Contains(err.Error(), "nosecret") || !strings.Contains(err.Error(), "secret_key") {
		t.Fatalf("missing secret error = %v", err)
	}

	// Optional access_key_env overrides access_key for signing.
	t.Setenv("TEST_S3_ENV_ACCESS", "AKIAFROMENV")
	probeAccess, _ := newAuthProbeServer(t, "AKIAFROMENV", "some-secret", "us-east-1")
	body = fmt.Sprintf(`{"libraries":[{"id":"envaccess","kind":"s3","endpoint":%q,"region":"us-east-1","bucket":"saves","access_key":"AKIACONFIG","access_key_env":"TEST_S3_ENV_ACCESS","secret_key":"some-secret","path_style":"on"}]}`, probeAccess.URL)
	path = writeLibrariesFile(t, body)
	backends, indexes, err = loadWebBackends(path, "", 1<<20, nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, index := range indexes {
		_ = index.Close()
	}
	backend, ok = backends[0].Backend.(*links3.Backend)
	if !ok {
		t.Fatalf("backend type %T", backends[0].Backend)
	}
	if headErr := backend.HeadBucket(context.Background()); headErr != nil {
		t.Fatalf("access_key_env was not used: %+v", headErr)
	}
}

func TestLoadS3ValidationErrors(t *testing.T) {
	cases := []struct {
		name    string
		body    string
		wantSub string
	}{
		{
			name:    "missing endpoint",
			body:    `{"libraries":[{"id":"bad","kind":"s3","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "endpoint",
		},
		{
			name:    "missing region",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "region",
		},
		{
			name:    "missing bucket",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "bucket",
		},
		{
			name:    "missing access key",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","secret_key":"super-secret-value"}]}`,
			wantSub: "access_key",
		},
		{
			name:    "missing secret key",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak"}]}`,
			wantSub: "secret_key",
		},
		{
			name:    "traversal prefix",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","prefix":"../escape","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "prefix",
		},
		{
			name:    "backslash prefix",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","prefix":"a\\b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "prefix",
		},
		{
			name:    "control prefix",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","prefix":"a\u0000b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "prefix",
		},
		{
			name:    "invalid path style",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","path_style":"weird","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "path_style",
		},
		{
			name:    "bad endpoint scheme",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"ftp://example.com","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "http or https",
		},
		{
			name:    "endpoint with path",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"https://example.com/api","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "path",
		},
		{
			name:    "slash bucket",
			body:    `{"libraries":[{"id":"bad","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"a/b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "bucket",
		},
		{
			name: "duplicate id",
			body: `{"libraries":[
				{"id":"dup","kind":"webdav","url":"http://127.0.0.1:1/dav"},
				{"id":"dup","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}
			]}`,
			wantSub: "duplicate",
		},
		{
			name:    "reserved id",
			body:    `{"libraries":[{"id":"local","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "reserved",
		},
		{
			name:    "local kind",
			body:    `{"libraries":[{"id":"bad","kind":"local","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "local",
		},
		{
			name:    "http kind",
			body:    `{"libraries":[{"id":"bad","kind":"http","url":"https://example.invalid/v1"}]}`,
			wantSub: "not supported",
		},
		{
			name:    "unknown kind",
			body:    `{"libraries":[{"id":"bad","kind":"gcs","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"super-secret-value"}]}`,
			wantSub: "unsupported kind",
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			path := writeLibrariesFile(t, tc.body)
			backends, indexes, err := loadWebBackends(path, "", 1<<20, nil)
			for _, index := range indexes {
				_ = index.Close()
			}
			if err == nil {
				t.Fatalf("expected error, got backends=%+v", backends)
			}
			if !strings.Contains(err.Error(), tc.wantSub) {
				t.Fatalf("error %q missing %q", err.Error(), tc.wantSub)
			}
			if strings.Contains(err.Error(), "super-secret-value") {
				t.Fatalf("error leaks secret: %v", err)
			}
			if tc.name != "reserved id" && tc.name != "local kind" && tc.name != "http kind" && !strings.Contains(err.Error(), "bad") &&
				!strings.Contains(err.Error(), "dup") {
				t.Fatalf("error %q should mention library id", err.Error())
			}
		})
	}
}

func TestLoadS3IndexModesAndWebDAVDefaultIndex(t *testing.T) {
	dir := t.TempDir()
	indexPath := filepath.Join(dir, "linksave-server.sqlite")
	explicitPath := filepath.Join(dir, "custom", "explicit.sqlite")
	body := fmt.Sprintf(`{"libraries":[
		{"id":"idxdefault","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"sk"},
		{"id":"idxoff","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"sk","index":"off"},
		{"id":"idxexplicit","kind":"s3","endpoint":"http://127.0.0.1:1","region":"us-east-1","bucket":"b","access_key":"ak","secret_key":"sk","index":%q},
		{"id":"davdefault","kind":"webdav","url":"http://127.0.0.1:1/dav"}
	]}`, explicitPath)
	path := writeLibrariesFile(t, body)
	backends, indexes, err := loadWebBackends(path, indexPath, 1<<20, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		for _, index := range indexes {
			_ = index.Close()
		}
	}()
	if len(backends) != 4 {
		t.Fatalf("backends=%d", len(backends))
	}
	byID := map[string]int{}
	for i, backend := range backends {
		byID[backend.ID] = i
	}
	defaultBefore := backends[byID["idxdefault"]]
	if defaultBefore.Index == nil || defaultBefore.IndexPath != filepath.Join(dir, "linksave-server-idxdefault.sqlite") || defaultBefore.IndexConfig != "" {
		t.Fatalf("default s3 index=%+v", defaultBefore)
	}
	if _, statErr := os.Stat(defaultBefore.IndexPath); statErr != nil {
		t.Fatalf("default s3 index file missing: %v", statErr)
	}
	off := backends[byID["idxoff"]]
	if off.Index != nil || off.IndexPath != "" || off.IndexConfig != "off" {
		t.Fatalf("off s3 index=%+v", off)
	}
	explicit := backends[byID["idxexplicit"]]
	if explicit.Index == nil || explicit.IndexPath != explicitPath || explicit.IndexConfig != explicitPath {
		t.Fatalf("explicit s3 index=%+v", explicit)
	}
	if _, statErr := os.Stat(explicitPath); statErr != nil {
		t.Fatalf("explicit s3 index file missing: %v", statErr)
	}
	davDefault := backends[byID["davdefault"]]
	if davDefault.Index == nil || davDefault.IndexPath != filepath.Join(dir, "linksave-server-davdefault.sqlite") {
		t.Fatalf("webdav default index=%+v", davDefault)
	}
	if len(indexes) != 3 {
		t.Fatalf("indexes=%d, want 3", len(indexes))
	}
}

func TestLoadS3LoggingDoesNotLeakCredentials(t *testing.T) {
	t.Setenv("TEST_S3_LOG_SECRET", "env-log-secret-value")
	body := fmt.Sprintf(`{"libraries":[
		{"id":"r2","name":"My R2","kind":"s3","endpoint":"http://127.0.0.1:1","region":"auto","bucket":"saves","prefix":"/linksave/","access_key":"VERYACCESSKEY123","secret_key":"config-log-secret","secret_key_env":"TEST_S3_LOG_SECRET","path_style":"auto","index":"off"}
	]}`)
	path := writeLibrariesFile(t, body)
	var buffer bytes.Buffer
	logger := log.New(&buffer, "", 0)
	backends, indexes, err := loadWebBackends(path, "", 1<<20, logger)
	if err != nil {
		t.Fatal(err)
	}
	for _, index := range indexes {
		_ = index.Close()
	}
	if len(backends) != 1 {
		t.Fatalf("backends=%d", len(backends))
	}
	logged := buffer.String()
	for _, want := range []string{"s3 library r2", "My R2", "s3://saves/linksave", "http://127.0.0.1:1", "saves", "auto", "linksave"} {
		if !strings.Contains(logged, want) {
			t.Errorf("log %q missing %q", logged, want)
		}
	}
	for _, secret := range []string{"env-log-secret-value", "config-log-secret", "VERYACCESSKEY123"} {
		if strings.Contains(logged, secret) {
			t.Errorf("log %q leaks %q", logged, secret)
		}
	}
}

func TestBackendConfigJSONOmitsS3FieldsForOldEntries(t *testing.T) {
	raw, err := json.Marshal(backendConfig{ID: "old", Kind: "webdav", URL: "https://example.invalid/dav", Username: "u", Password: "p"})
	if err != nil {
		t.Fatal(err)
	}
	text := string(raw)
	for _, unwanted := range []string{"endpoint", "region", "bucket", "prefix", "access_key", "secret_key", "path_style"} {
		if strings.Contains(text, `"`+unwanted+`"`) {
			t.Errorf("old webdav JSON unexpectedly contains %q: %s", unwanted, text)
		}
	}
}
