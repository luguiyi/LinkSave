package httpapi

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/storage"
)

func mustStore(t *testing.T, root string) *storage.Store {
	t.Helper()
	store, err := storage.New(root, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.Mkdir("GBA"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); err != nil {
		t.Fatal(err)
	}
	return store
}

func loginCookie(t *testing.T, serverURL, username, password string) *http.Cookie {
	t.Helper()
	body, _ := json.Marshal(map[string]string{"username": username, "password": password})
	req, err := http.NewRequest(http.MethodPost, serverURL+"/v1/web/login", bytes.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		raw, _ := io.ReadAll(resp.Body)
		t.Fatalf("login %s status=%d body=%s", username, resp.StatusCode, raw)
	}
	for _, cookie := range resp.Cookies() {
		if cookie.Name == sessionCookieName {
			return cookie
		}
	}
	t.Fatal("login did not set a session cookie")
	return nil
}

func sessionRequest(t *testing.T, method, url string, cookie *http.Cookie, body io.Reader) *http.Response {
	t.Helper()
	req, err := http.NewRequest(method, url, body)
	if err != nil {
		t.Fatal(err)
	}
	req.AddCookie(cookie)
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	return resp
}

func TestWebUsersAndLibraryACL(t *testing.T) {
	base := t.TempDir()
	adminRoot := filepath.Join(base, "admin")
	usersRoot := filepath.Join(base, "users")
	aliceRoot := filepath.Join(usersRoot, "alice")
	adminStore := mustStore(t, adminRoot)
	_ = mustStore(t, aliceRoot)

	users, err := auth.Open(filepath.Join(base, "users.sqlite"))
	if err != nil {
		t.Fatal(err)
	}
	defer users.Close()
	if _, err := users.BootstrapAdmin("admin", "admin-pass", "local", adminRoot); err != nil {
		t.Fatal(err)
	}
	if _, err := users.CreateUser("alice", "Alice", "alice-pass", auth.RoleUser, "user-alice", aliceRoot); err != nil {
		t.Fatal(err)
	}
	davStore := mustStore(t, filepath.Join(base, "dav"))
	handler := New(Config{
		Store:     adminStore,
		Users:     users,
		UsersRoot: usersRoot,
		WebBackends: []WebBackendConfig{
			{ID: "dav", Name: "DAV", Kind: "webdav", Backend: davStore},
		},
	})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()

	adminCookie := loginCookie(t, server.URL, "admin", "admin-pass")
	resp := sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries/local/overview", adminCookie, nil)
	overview := decodeJSON(t, resp)
	if overview["auth"] != true {
		t.Fatalf("multi-user overview must report authentication enabled: %+v", overview)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", adminCookie, nil)
	value := decodeJSON(t, resp)
	libraries := value["libraries"].([]any)
	if len(libraries) != 3 {
		t.Fatalf("admin libraries = %+v", libraries)
	}

	aliceCookie := loginCookie(t, server.URL, "alice", "alice-pass")
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", aliceCookie, nil)
	value = decodeJSON(t, resp)
	libraries = value["libraries"].([]any)
	if len(libraries) != 1 || libraries[0].(map[string]any)["id"] != "user-alice" {
		t.Fatalf("alice libraries = %+v", libraries)
	}

	// A normal user cannot discover or access the admin root or WebDAV.
	for _, path := range []string{"/v1/web/libraries/local/games", "/v1/web/libraries/dav/games"} {
		resp = sessionRequest(t, http.MethodGet, server.URL+path, aliceCookie, nil)
		resp.Body.Close()
		if resp.StatusCode != http.StatusNotFound {
			t.Fatalf("alice %s status = %d", path, resp.StatusCode)
		}
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries/user-alice/games", aliceCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("alice own library status = %d", resp.StatusCode)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/games", aliceCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("alice legacy default library status = %d", resp.StatusCode)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/objects?path=&list=1", aliceCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("alice session file list status = %d", resp.StatusCode)
	}
	resp = sessionRequest(t, http.MethodPut, server.URL+"/v1/objects?path=session-write.txt", aliceCookie, strings.NewReader("no"))
	resp.Body.Close()
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("session API write status = %d", resp.StatusCode)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries/dav/games", adminCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("admin WebDAV status = %d", resp.StatusCode)
	}

	// Admin-only user management.
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/users", aliceCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("alice users status = %d", resp.StatusCode)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/webdav", aliceCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("alice webdav admin status = %d", resp.StatusCode)
	}
	createBody := []byte(`{"username":"bob","display_name":"Bob","password":"bob-password"}`)
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/users", bytes.NewReader(createBody))
	req.AddCookie(adminCookie)
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusCreated || value["user"].(map[string]any)["username"] != "bob" {
		t.Fatalf("create bob status=%d value=%+v", resp.StatusCode, value)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", adminCookie, nil)
	value = decodeJSON(t, resp)
	libraries = value["libraries"].([]any)
	foundBob := false
	for _, item := range libraries {
		entry := item.(map[string]any)
		if entry["id"] == "user-bob" {
			foundBob = true
		}
	}
	if !foundBob {
		t.Fatalf("admin libraries missing bob: %+v", libraries)
	}

	bobCookie := loginCookie(t, server.URL, "bob", "bob-password")
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", bobCookie, nil)
	value = decodeJSON(t, resp)
	libraries = value["libraries"].([]any)
	if len(libraries) != 1 || libraries[0].(map[string]any)["id"] != "user-bob" {
		t.Fatalf("bob libraries = %+v", libraries)
	}

	// Disabling a user invalidates the session and blocks login.
	patchBody := []byte(`{"enabled":false}`)
	req, _ = http.NewRequest(http.MethodPatch, server.URL+"/v1/web/users/bob", bytes.NewReader(patchBody))
	req.AddCookie(adminCookie)
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("disable bob status = %d", resp.StatusCode)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", bobCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("disabled session status = %d", resp.StatusCode)
	}
	body, _ := json.Marshal(map[string]string{"username": "bob", "password": "bob-password"})
	req, _ = http.NewRequest(http.MethodPost, server.URL+"/v1/web/login", bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("disabled login status = %d", resp.StatusCode)
	}
}

func TestObjectAPIUsesPerUserStore(t *testing.T) {
	base := t.TempDir()
	adminRoot := filepath.Join(base, "admin")
	usersRoot := filepath.Join(base, "users")
	aliceRoot := filepath.Join(usersRoot, "alice")
	adminStore := mustStore(t, adminRoot)
	_ = mustStore(t, aliceRoot)
	users, err := auth.Open(filepath.Join(base, "users.sqlite"))
	if err != nil {
		t.Fatal(err)
	}
	defer users.Close()
	if _, err := users.BootstrapAdmin("admin", "admin-pass", "local", adminRoot); err != nil {
		t.Fatal(err)
	}
	if _, err := users.CreateUser("alice", "Alice", "alice-pass", auth.RoleUser, "user-alice", aliceRoot); err != nil {
		t.Fatal(err)
	}
	handler := New(Config{Store: adminStore, Users: users, UsersRoot: usersRoot})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()

	put := func(user, pass, path, content string) int {
		req, _ := http.NewRequest(http.MethodPut, server.URL+"/v1/objects?path="+path, strings.NewReader(content))
		req.SetBasicAuth(user, pass)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		return resp.StatusCode
	}
	get := func(user, pass, path string) (int, string) {
		req, _ := http.NewRequest(http.MethodGet, server.URL+"/v1/objects?path="+path, nil)
		req.SetBasicAuth(user, pass)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		raw, _ := io.ReadAll(resp.Body)
		return resp.StatusCode, string(raw)
	}

	if status := put("alice", "alice-pass", "alice.txt", "alice"); status != http.StatusCreated {
		t.Fatalf("alice put status = %d", status)
	}
	if status, body := get("alice", "alice-pass", "alice.txt"); status != http.StatusOK || body != "alice" {
		t.Fatalf("alice get status=%d body=%q", status, body)
	}
	if status, _ := get("admin", "admin-pass", "alice.txt"); status != http.StatusNotFound {
		t.Fatalf("admin read alice file status = %d", status)
	}
	if status := put("admin", "admin-pass", "admin.txt", "admin"); status != http.StatusCreated {
		t.Fatalf("admin put status = %d", status)
	}
	if status, _ := get("alice", "alice-pass", "admin.txt"); status != http.StatusNotFound {
		t.Fatalf("alice read admin file status = %d", status)
	}
	if status, _ := get("alice", "wrong", "alice.txt"); status != http.StatusUnauthorized {
		t.Fatalf("wrong password status = %d", status)
	}
}
