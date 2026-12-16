package s3

import (
	"bytes"
	"encoding/hex"
	"net/http"
	"net/url"
	"strings"
	"testing"
	"time"
)

func TestSigV4OfficialGetObjectVector(t *testing.T) {
	req, err := http.NewRequest(http.MethodGet, "https://examplebucket.s3.amazonaws.com/test.txt", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Range", "bytes=0-9")
	now := time.Date(2013, 5, 24, 0, 0, 0, 0, time.UTC)
	signRequest(req, emptyPayloadSHA256, "AKIAIOSFODNN7EXAMPLE",
		"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "", "us-east-1", now)

	wantAuth := "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request," +
		"SignedHeaders=host;range;x-amz-content-sha256;x-amz-date," +
		"Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
	if got := req.Header.Get("Authorization"); got != wantAuth {
		t.Fatalf("Authorization = %q, want %q", got, wantAuth)
	}
	if got := req.Header.Get("X-Amz-Date"); got != "20130524T000000Z" {
		t.Fatalf("x-amz-date = %q", got)
	}
	if got := req.Header.Get("X-Amz-Content-Sha256"); got != emptyPayloadSHA256 {
		t.Fatalf("x-amz-content-sha256 = %q", got)
	}
}

func TestDeriveSigningKeyOfficialVector(t *testing.T) {
	key := deriveSigningKey("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "20150830", "us-east-1", "iam")
	if got := hex.EncodeToString(key); got != "c4afb1cc5771d871763a393e44b703571b55cc28424d1a5e86da6ed3c154a4b9" {
		t.Fatalf("signing key = %s", got)
	}
}

func TestURIEncode(t *testing.T) {
	cases := []struct {
		input       string
		encodeSlash bool
		want        string
	}{
		{"AZaz09-_.~", true, "AZaz09-_.~"},
		{"a b", true, "a%20b"},
		{"a/b", true, "a%2Fb"},
		{"a/b", false, "a/b"},
		{"+", true, "%2B"},
		{"%", true, "%25"},
		{"(1)", true, "%281%29"},
		{"!*'", true, "%21%2A%27"},
		{"存档", true, "%E5%AD%98%E6%A1%A3"},
		{"GBA/存档 1+%25(1).txt", false, "GBA/%E5%AD%98%E6%A1%A3%201%2B%2525%281%29.txt"},
	}
	for _, tc := range cases {
		if got := uriEncode(tc.input, tc.encodeSlash); got != tc.want {
			t.Errorf("uriEncode(%q, %v) = %q, want %q", tc.input, tc.encodeSlash, got, tc.want)
		}
	}
}

func TestCanonicalQueryString(t *testing.T) {
	values := url.Values{}
	values.Set("list-type", "2")
	values.Set("prefix", "a b/+%")
	values.Set("delimiter", "/")
	values["k"] = []string{"z", "a"}
	got := canonicalQueryString(values)
	want := "delimiter=%2F&k=a&k=z&list-type=2&prefix=a%20b%2F%2B%25"
	if got != want {
		t.Fatalf("canonical query = %q, want %q", got, want)
	}
	if strings.Contains(got, "+") {
		t.Fatalf("canonical query must not use '+' for spaces: %q", got)
	}
}

func TestSigV4SignedHeadersIncludeAllAmzHeadersAndToken(t *testing.T) {
	b, err := New(Config{
		Endpoint: "https://s3.us-east-1.amazonaws.com", Region: "us-east-1",
		Bucket: "examplebucket", Prefix: "/linksave", PathStyle: "off",
		AccessKey: "AKIAIOSFODNN7EXAMPLE", SecretKey: "secret",
		SessionToken: "session-token",
	})
	if err != nil {
		t.Fatal(err)
	}
	u, encoded := b.newObjectURL("dir/存档 1+%.txt", false)
	if encoded != "/dir/%E5%AD%98%E6%A1%A3%201%2B%25.txt" {
		t.Fatalf("encoded path = %q", encoded)
	}
	if u.Host != "examplebucket.s3.us-east-1.amazonaws.com" {
		t.Fatalf("virtual host = %q", u.Host)
	}
	req, err := http.NewRequest(http.MethodPut, u.String(), bytes.NewReader([]byte("hello")))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("x-amz-copy-source", "/bucket/src%20file.txt")
	req.Header.Set("Content-Type", "application/octet-stream")
	payloadHash := sha256Hex([]byte("hello"))
	signRequest(req, payloadHash, "AKIAIOSFODNN7EXAMPLE", "secret", "session-token", "us-east-1",
		time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC))
	auth := req.Header.Get("Authorization")
	for _, want := range []string{
		"Credential=AKIAIOSFODNN7EXAMPLE/20260102/us-east-1/s3/aws4_request",
		"SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-copy-source;x-amz-date;x-amz-security-token",
		"Signature=",
	} {
		if !strings.Contains(auth, want) {
			t.Errorf("auth %q missing %q", auth, want)
		}
	}
	if req.Header.Get("X-Amz-Security-Token") != "session-token" {
		t.Fatalf("session token header missing")
	}
	if req.URL.EscapedPath() != encoded {
		t.Fatalf("wire escaped path = %q, want %q", req.URL.EscapedPath(), encoded)
	}
}

func TestCopySourceHeaderEncoding(t *testing.T) {
	b, err := New(Config{
		Endpoint: "http://127.0.0.1:9000", Region: "us-east-1", Bucket: "my.bucket",
		PathStyle: "on", AccessKey: "ak", SecretKey: "sk",
	})
	if err != nil {
		t.Fatal(err)
	}
	got := b.copySourceHeader("GBA/存档 1+%25(1).txt")
	want := "/my.bucket/GBA/%E5%AD%98%E6%A1%A3%201%2B%2525%281%29.txt"
	if got != want {
		t.Fatalf("copy source = %q, want %q", got, want)
	}
}

func TestPathStyleAndURLConstruction(t *testing.T) {
	cases := []struct {
		name           string
		endpoint       string
		pathStyle      string
		wantHost       string
		wantPath       string
		wantBucketPath string
		wantBucketHost string
	}{
		{
			name: "aws auto virtual", endpoint: "https://s3.us-east-1.amazonaws.com", pathStyle: "auto",
			wantHost: "my-bucket.s3.us-east-1.amazonaws.com", wantPath: "/a/b%20c.txt",
			wantBucketPath: "/", wantBucketHost: "my-bucket.s3.us-east-1.amazonaws.com",
		},
		{
			name: "aws endpoint auto virtual", endpoint: "https://s3.amazonaws.com/", pathStyle: "",
			wantHost: "my-bucket.s3.amazonaws.com", wantPath: "/a/b%20c.txt",
			wantBucketPath: "/", wantBucketHost: "my-bucket.s3.amazonaws.com",
		},
		{
			name: "aws forced path", endpoint: "https://s3.us-east-1.amazonaws.com", pathStyle: "on",
			wantHost: "s3.us-east-1.amazonaws.com", wantPath: "/my-bucket/a/b%20c.txt",
			wantBucketPath: "/my-bucket", wantBucketHost: "s3.us-east-1.amazonaws.com",
		},
		{
			name: "aws forced virtual", endpoint: "http://s3.amazonaws.com:9000", pathStyle: "off",
			wantHost: "my-bucket.s3.amazonaws.com:9000", wantPath: "/a/b%20c.txt",
			wantBucketPath: "/", wantBucketHost: "my-bucket.s3.amazonaws.com:9000",
		},
		{
			name: "ip auto path", endpoint: "http://127.0.0.1:9000", pathStyle: "auto",
			wantHost: "127.0.0.1:9000", wantPath: "/my-bucket/a/b%20c.txt",
			wantBucketPath: "/my-bucket", wantBucketHost: "127.0.0.1:9000",
		},
		{
			name: "localhost auto path", endpoint: "http://localhost:9000", pathStyle: "auto",
			wantHost: "localhost:9000", wantPath: "/my-bucket/a/b%20c.txt",
			wantBucketPath: "/my-bucket", wantBucketHost: "localhost:9000",
		},
		{
			name: "custom domain auto path", endpoint: "https://minio.example.com", pathStyle: "auto",
			wantHost: "minio.example.com", wantPath: "/my-bucket/a/b%20c.txt",
			wantBucketPath: "/my-bucket", wantBucketHost: "minio.example.com",
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			b, err := New(Config{
				Endpoint: tc.endpoint, Region: "us-east-1", Bucket: "my-bucket",
				PathStyle: tc.pathStyle, AccessKey: "ak", SecretKey: "sk",
			})
			if err != nil {
				t.Fatal(err)
			}
			u, encoded := b.newObjectURL("a/b c.txt", false)
			if u.Host != tc.wantHost || encoded != tc.wantPath || u.RawPath != tc.wantPath {
				t.Fatalf("object url host=%q rawPath=%q encoded=%q; want host=%q path=%q",
					u.Host, u.RawPath, encoded, tc.wantHost, tc.wantPath)
			}
			if got := u.EscapedPath(); got != tc.wantPath {
				t.Fatalf("escaped path = %q, want %q", got, tc.wantPath)
			}
			bucketURL, bucketEncoded := b.newObjectURL("", true)
			if bucketURL.Host != tc.wantBucketHost || bucketEncoded != tc.wantBucketPath {
				t.Fatalf("bucket url host=%q path=%q; want host=%q path=%q",
					bucketURL.Host, bucketEncoded, tc.wantBucketHost, tc.wantBucketPath)
			}
		})
	}
}

func TestNewConfigValidation(t *testing.T) {
	base := Config{
		Endpoint: "https://s3.us-east-1.amazonaws.com", Region: "us-east-1",
		Bucket: "bucket", Prefix: "/linksave/", AccessKey: "ak", SecretKey: "sk",
	}
	valid, err := New(base)
	if err != nil {
		t.Fatalf("valid config rejected: %v", err)
	}
	if valid.Prefix() != "linksave" || valid.Root() != "s3://bucket/linksave" {
		t.Fatalf("prefix=%q root=%q", valid.Prefix(), valid.Root())
	}
	if strings.Contains(valid.Root(), "ak") || strings.Contains(valid.Root(), "sk") {
		t.Fatalf("root leaks credentials: %q", valid.Root())
	}

	cases := []struct {
		name    string
		mutate  func(*Config)
		wantSub string
	}{
		{"empty endpoint", func(c *Config) { c.Endpoint = "" }, "endpoint"},
		{"bad scheme", func(c *Config) { c.Endpoint = "ftp://example.com" }, "http or https"},
		{"no host", func(c *Config) { c.Endpoint = "https://" }, "host"},
		{"credentials in endpoint", func(c *Config) { c.Endpoint = "https://user:pass@example.com" }, "credentials"},
		{"query in endpoint", func(c *Config) { c.Endpoint = "https://example.com?x=1" }, "query"},
		{"path in endpoint", func(c *Config) { c.Endpoint = "https://example.com/api" }, "path"},
		{"empty region", func(c *Config) { c.Region = "" }, "region"},
		{"bad region", func(c *Config) { c.Region = "eu west" }, "region"},
		{"empty bucket", func(c *Config) { c.Bucket = "" }, "bucket"},
		{"slash bucket", func(c *Config) { c.Bucket = "a/b" }, "bucket"},
		{"dotdot prefix", func(c *Config) { c.Prefix = "/a/../b" }, "prefix"},
		{"dot prefix", func(c *Config) { c.Prefix = "a/./b" }, "prefix"},
		{"backslash prefix", func(c *Config) { c.Prefix = `a\b` }, "prefix"},
		{"control prefix", func(c *Config) { c.Prefix = "a\x00b" }, "prefix"},
		{"empty access key", func(c *Config) { c.AccessKey = "" }, "access_key"},
		{"empty secret key", func(c *Config) { c.SecretKey = "" }, "secret_key"},
		{"bad path style", func(c *Config) { c.PathStyle = "maybe" }, "path_style"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			cfg := base
			tc.mutate(&cfg)
			_, err := New(cfg)
			if err == nil {
				t.Fatal("expected error")
			}
			if !strings.Contains(err.Error(), tc.wantSub) {
				t.Fatalf("error = %q, want substring %q", err.Error(), tc.wantSub)
			}
			if strings.Contains(err.Error(), "sk") && tc.name != "empty secret key" {
				// Base secret is short; make sure the secret value itself is not
				// reflected in any validation error.
				if strings.Contains(err.Error(), base.SecretKey) {
					t.Fatalf("error leaks secret: %v", err)
				}
			}
		})
	}
}

func TestPrefixAndRelativePathValidation(t *testing.T) {
	prefixCases := []struct {
		input string
		want  string
		ok    bool
	}{
		{"", "", true},
		{"/", "", true},
		{"linksave", "linksave", true},
		{"/linksave/", "linksave", true},
		{"//a//b//", "a/b", true},
		{"  /a/b/  ", "a/b", true},
		{"a b/c", "a b/c", true},
		{"../x", "", false},
		{"a/../b", "", false},
		{"a/./b", "", false},
		{`a\b`, "", false},
		{"a\x00b", "", false},
		{"a\nb", "", false},
	}
	for _, tc := range prefixCases {
		got, err := normalizePrefix(tc.input)
		if tc.ok {
			if err != nil || got != tc.want {
				t.Errorf("normalizePrefix(%q) = %q, %v; want %q", tc.input, got, err, tc.want)
			}
		} else if err == nil {
			t.Errorf("normalizePrefix(%q) succeeded with %q, want error", tc.input, got)
		}
	}

	relCases := []struct {
		input string
		want  string
		ok    bool
	}{
		{"", "", true},
		{"layout.json", "layout.json", true},
		{"GBA/abc/meta.json", "GBA/abc/meta.json", true},
		{"存档 1+%.txt", "存档 1+%.txt", true},
		{"/abs", "", false},
		{`a\b`, "", false},
		{"a//b", "", false},
		{"a/./b", "", false},
		{"a/../b", "", false},
		{"a/", "", false},
		{"a\x00b", "", false},
		{"a\tb", "", false},
	}
	for _, tc := range relCases {
		got, serr := cleanRel(tc.input)
		if tc.ok {
			if serr != nil || got != tc.want {
				t.Errorf("cleanRel(%q) = %q, %v; want %q", tc.input, got, serr, tc.want)
			}
		} else if serr == nil || serr.Status != http.StatusBadRequest || serr.Code != "bad_path" {
			t.Errorf("cleanRel(%q) = %q, %v; want bad_path error", tc.input, got, serr)
		}
	}
}
