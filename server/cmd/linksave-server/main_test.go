package main

import (
	"log"
	"os"
	"path/filepath"
	"testing"
)

func TestLoadWebBackends(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "backends.json")
	body := `{
		"backends": [
			{"id":"one","name":"One","url":"https://example.invalid/dav","password_env":"TEST_WEBDAV_PW"},
			{"id":"two","url":"http://127.0.0.1:1/dav","read_only":true,"index":"off"}
		]
	}`
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("TEST_WEBDAV_PW", "secret")
	logger := log.New(os.Stderr, "", 0)

	backends, indexes, err := loadWebBackends(path, "", 1<<20, logger)
	if err != nil {
		t.Fatal(err)
	}
	if len(backends) != 2 || len(indexes) != 0 {
		t.Fatalf("backends=%+v indexes=%d", backends, len(indexes))
	}
	if backends[0].ID != "one" || backends[0].Kind != "webdav" || backends[0].ReadOnly {
		t.Fatalf("backend one=%+v", backends[0])
	}
	if backends[1].ID != "two" || !backends[1].ReadOnly {
		t.Fatalf("backend two=%+v", backends[1])
	}
}

func TestLoadWebBackendsRejectsDuplicates(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "backends.json")
	body := `{"backends":[
		{"id":"dup","url":"http://127.0.0.1:1/dav"},
		{"id":"dup","url":"http://127.0.0.1:1/dav"}
	]}`
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, _, err := loadWebBackends(path, "", 1<<20, nil); err == nil {
		t.Fatal("duplicate ids must be rejected")
	}
}
