package httpapi

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/luguiyi/linksave-server/internal/storage"
)

func newServer(t *testing.T, user, pass string) *httptest.Server {
	t.Helper()
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	handler := New(Config{Store: store, Username: user, Password: pass})
	return httptest.NewServer(handler)
}

func request(t *testing.T, method, url string, body []byte, user, pass string) *http.Response {
	t.Helper()
	req, err := http.NewRequest(method, url, bytes.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	if user != "" {
		req.SetBasicAuth(user, pass)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	return resp
}

func TestHealthAndAuth(t *testing.T) {
	server := newServer(t, "alice", "secret")
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/v1/health", nil, "", "")
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("missing auth status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodGet, server.URL+"/v1/health", nil, "alice", "wrong")
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("wrong auth status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodGet, server.URL+"/v1/health", nil, "alice", "secret")
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("health status = %d", resp.StatusCode)
	}
	var value map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&value); err != nil {
		t.Fatal(err)
	}
	if value["ok"] != true || value["api"] != float64(1) {
		t.Fatalf("health = %+v", value)
	}
}

func TestObjectAPI(t *testing.T) {
	server := newServer(t, "", "")
	defer server.Close()
	base := server.URL + "/v1"

	resp := request(t, http.MethodPost, base+"/objects/mkdir?path=GBA%2Fabc", nil, "", "")
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("mkdir status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodPut, base+"/objects?path=GBA%2Fabc%2Fstate", []byte("hello"), "", "")
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("put status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodGet, base+"/objects?path=GBA%2Fabc%2Fstate", nil, "", "")
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || string(body) != "hello" {
		t.Fatalf("get status=%d body=%q", resp.StatusCode, body)
	}

	resp = request(t, http.MethodGet, base+"/objects?path=GBA%2Fabc%2Fstate&stat=1", nil, "", "")
	var entry storage.Entry
	if err := json.NewDecoder(resp.Body).Decode(&entry); err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if entry.Size != 5 || entry.IsDir {
		t.Fatalf("stat = %+v", entry)
	}

	resp = request(t, http.MethodGet, base+"/objects?path=GBA%2Fabc&list=1", nil, "", "")
	var listing struct {
		Entries []storage.Entry `json:"entries"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&listing); err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if len(listing.Entries) != 1 || listing.Entries[0].Name != "state" {
		t.Fatalf("list = %+v", listing)
	}

	moveBody, _ := json.Marshal(map[string]string{"from": "GBA/abc/state", "to": "GBA/abc/state2"})
	resp = request(t, http.MethodPost, base+"/objects/move", moveBody, "", "")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("move status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodDelete, base+"/objects?path=GBA%2Fabc%2Fstate2", nil, "", "")
	if resp.StatusCode != http.StatusNoContent {
		t.Fatalf("delete status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodGet, base+"/objects?path=GBA%2Fabc%2Fstate2", nil, "", "")
	if resp.StatusCode != http.StatusNotFound {
		t.Fatalf("missing get status = %d", resp.StatusCode)
	}
	resp.Body.Close()
}

func TestMoveConflictAndBadPath(t *testing.T) {
	server := newServer(t, "", "")
	defer server.Close()
	base := server.URL + "/v1"
	request(t, http.MethodPost, base+"/objects/mkdir?path=a", nil, "", "").Body.Close()
	request(t, http.MethodPut, base+"/objects?path=a%2Fsrc", []byte("x"), "", "").Body.Close()
	request(t, http.MethodPut, base+"/objects?path=a%2Fdst", []byte("y"), "", "").Body.Close()
	body, _ := json.Marshal(map[string]string{"from": "a/src", "to": "a/dst"})
	resp := request(t, http.MethodPost, base+"/objects/move", body, "", "")
	if resp.StatusCode != http.StatusConflict {
		t.Fatalf("move conflict status = %d", resp.StatusCode)
	}
	resp.Body.Close()

	resp = request(t, http.MethodGet, base+"/objects?path=..%2Fescape", nil, "", "")
	if resp.StatusCode != http.StatusBadRequest {
		t.Fatalf("traversal status = %d", resp.StatusCode)
	}
	resp.Body.Close()
}
