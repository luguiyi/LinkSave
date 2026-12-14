package httpapi

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/storage"
)

func TestWebDAVAdminCRUDAndPersistence(t *testing.T) {
	base := t.TempDir()
	adminStore, err := storage.New(filepath.Join(base, "admin"), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	configPath := filepath.Join(base, "libraries.json")
	handler := New(Config{
		Store:         adminStore,
		LibrariesPath: configPath,
	})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()
	davServer, _ := newDAVServer(t)
	defer davServer.Close()

	create := map[string]any{
		"name":            "My DAV",
		"url":             davServer.URL + "/dav",
		"username":        "dav-user",
		"password":        "secret-pass",
		"read_only":       false,
		"timeout_seconds": 10,
	}
	body, _ := json.Marshal(create)
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/webdav", bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("create status=%d value=%+v", resp.StatusCode, value)
	}
	library := value["library"].(map[string]any)
	id := library["id"].(string)
	if id == "" || library["name"] != "My DAV" || library["has_password"] != true {
		t.Fatalf("created library = %+v", library)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/webdav", nil, "", "")
	raw, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || strings.Contains(string(raw), "secret-pass") {
		t.Fatalf("list status=%d body=%s", resp.StatusCode, raw)
	}
	var listed map[string]any
	if err := json.Unmarshal(raw, &listed); err != nil {
		t.Fatal(err)
	}
	if len(listed["libraries"].([]any)) != 1 {
		t.Fatalf("listed libraries = %+v", listed)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, "", "")
	value = decodeJSON(t, resp)
	if len(value["libraries"].([]any)) != 2 {
		t.Fatalf("global libraries = %+v", value)
	}
	if !strings.Contains(mustRead(t, configPath), "dav-user") {
		t.Fatalf("config does not contain saved username: %s", mustRead(t, configPath))
	}

	req, _ = http.NewRequest(http.MethodPost, server.URL+"/v1/web/webdav/"+id+"/test", nil)
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["ok"] != true {
		t.Fatalf("test connection status=%d value=%+v", resp.StatusCode, value)
	}
	if value["status"] != "online" {
		t.Fatalf("test connection status field = %+v", value)
	}

	update := map[string]any{
		"name":            "Renamed DAV",
		"url":             davServer.URL + "/dav",
		"username":        "dav-user",
		"password":        "",
		"read_only":       true,
		"timeout_seconds": 10,
	}
	body, _ = json.Marshal(update)
	req, _ = http.NewRequest(http.MethodPatch, server.URL+"/v1/web/webdav/"+id, bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["library"].(map[string]any)["name"] != "Renamed DAV" {
		t.Fatalf("update status=%d value=%+v", resp.StatusCode, value)
	}
	if value["library"].(map[string]any)["read_only"] != true {
		t.Fatalf("updated read_only = %+v", value["library"])
	}
	if !strings.Contains(mustRead(t, configPath), "secret-pass") {
		t.Fatal("empty edit password should preserve the stored password")
	}

	davServer.Close()
	req, _ = http.NewRequest(http.MethodPost, server.URL+"/v1/web/webdav/"+id+"/test", nil)
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["ok"] != false || value["status"] != "error" {
		t.Fatalf("failed test status=%d value=%+v", resp.StatusCode, value)
	}
	if value["detail"] == "" {
		t.Fatalf("failed test has no detail: %+v", value)
	}

	req, _ = http.NewRequest(http.MethodDelete, server.URL+"/v1/web/webdav/"+id, nil)
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusNoContent {
		t.Fatalf("delete status = %d", resp.StatusCode)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/webdav", nil, "", "")
	value = decodeJSON(t, resp)
	if len(value["libraries"].([]any)) != 0 {
		t.Fatalf("remaining libraries = %+v", value)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, "", "")
	value = decodeJSON(t, resp)
	if len(value["libraries"].([]any)) != 1 {
		t.Fatalf("global libraries after delete = %+v", value)
	}
}

func mustRead(t *testing.T, path string) string {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(data)
}
