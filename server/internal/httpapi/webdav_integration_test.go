package httpapi

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
	"github.com/luguiyi/linksave-server/internal/webdav"
)

type davFixture struct {
	mu    sync.Mutex
	dirs  map[string]bool
	files map[string][]byte
}

func newDAVFixture() *davFixture {
	return &davFixture{dirs: map[string]bool{"": true}, files: map[string][]byte{}}
}

func (f *davFixture) mkdirs(rel string) {
	for _, part := range strings.Split(rel, "/") {
		if part == "" {
			continue
		}
		parent := path.Dir(rel)
		_ = parent
	}
	current := ""
	for _, part := range strings.Split(rel, "/") {
		if part == "" {
			continue
		}
		current = path.Join(current, part)
		f.dirs[current] = true
	}
}

func (f *davFixture) put(rel string, data []byte) {
	f.mu.Lock()
	defer f.mu.Unlock()
	parent := path.Dir(rel)
	if parent == "." {
		parent = ""
	}
	f.mkdirs(parent)
	f.files[rel] = append([]byte(nil), data...)
}

func (f *davFixture) children(rel string) []string {
	seen := map[string]bool{}
	var out []string
	add := func(candidate string) {
		if candidate == rel || candidate == "" {
			return
		}
		rest := candidate
		if rel != "" {
			prefix := rel + "/"
			if !strings.HasPrefix(candidate, prefix) {
				return
			}
			rest = strings.TrimPrefix(candidate, prefix)
		}
		if rest == "" || strings.Contains(rest, "/") {
			return
		}
		if !seen[rest] {
			seen[rest] = true
			out = append(out, rest)
		}
	}
	for dir := range f.dirs {
		add(dir)
	}
	for file := range f.files {
		add(file)
	}
	return out
}

func (f *davFixture) removeTree(rel string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	for file := range f.files {
		if file == rel || strings.HasPrefix(file, rel+"/") {
			delete(f.files, file)
		}
	}
	for dir := range f.dirs {
		if dir == rel || strings.HasPrefix(dir, rel+"/") {
			delete(f.dirs, dir)
		}
	}
}

func davPath(raw string) string {
	parsed, err := url.Parse(raw)
	if err != nil {
		return ""
	}
	rel := strings.TrimPrefix(parsed.Path, "/dav")
	return strings.Trim(rel, "/")
}

func newDAVServer(t *testing.T) (*httptest.Server, *davFixture) {
	t.Helper()
	fixture := newDAVFixture()
	mux := http.NewServeMux()
	mux.HandleFunc("/dav/", func(w http.ResponseWriter, r *http.Request) {
		rel := davPath(r.URL.Path)
		switch r.Method {
		case "PROPFIND":
			fixture.mu.Lock()
			isDir := fixture.dirs[rel]
			fixture.mu.Unlock()
			if !isDir {
				http.NotFound(w, r)
				return
			}
			fixture.mu.Lock()
			defer fixture.mu.Unlock()
			w.Header().Set("Content-Type", "application/xml; charset=utf-8")
			w.WriteHeader(http.StatusMultiStatus)
			baseHref := "/dav/" + rel
			if rel != "" {
				baseHref += "/"
			}
			_, _ = fmt.Fprintf(w, `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">`)
			_, _ = fmt.Fprintf(w, `<d:response><d:href>%s</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`, baseHref)
			children := fixture.children(rel)
			for _, name := range children {
				child := path.Join(rel, name)
				href := "/dav/" + child
				if fixture.dirs[child] {
					href += "/"
					_, _ = fmt.Fprintf(w, `<d:response><d:href>%s</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`, href)
				} else {
					_, _ = fmt.Fprintf(w, `<d:response><d:href>%s</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>%d</d:getcontentlength><d:getlastmodified>%s</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`, href, len(fixture.files[child]), time.Now().UTC().Format(http.TimeFormat))
				}
			}
			_, _ = fmt.Fprint(w, `</d:multistatus>`)
		case http.MethodGet:
			fixture.mu.Lock()
			data, ok := fixture.files[rel]
			fixture.mu.Unlock()
			if !ok {
				http.NotFound(w, r)
				return
			}
			_, _ = w.Write(data)
		case http.MethodPut:
			data, _ := io.ReadAll(r.Body)
			fixture.mu.Lock()
			parent := path.Dir(rel)
			if parent == "." {
				parent = ""
			}
			if !fixture.dirs[parent] {
				fixture.mu.Unlock()
				http.Error(w, "missing parent", http.StatusConflict)
				return
			}
			fixture.files[rel] = data
			fixture.mu.Unlock()
			w.WriteHeader(http.StatusCreated)
		case "MKCOL":
			fixture.mu.Lock()
			if fixture.dirs[rel] {
				fixture.mu.Unlock()
				w.WriteHeader(http.StatusMethodNotAllowed)
				return
			}
			parent := path.Dir(rel)
			if parent == "." {
				parent = ""
			}
			if !fixture.dirs[parent] {
				fixture.mu.Unlock()
				http.Error(w, "missing parent", http.StatusConflict)
				return
			}
			fixture.dirs[rel] = true
			fixture.mu.Unlock()
			w.WriteHeader(http.StatusCreated)
		case "MOVE":
			source := rel
			target := davPath(r.Header.Get("Destination"))
			if source == "" || target == "" {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			fixture.mu.Lock()
			for file, data := range fixture.files {
				if file == source || strings.HasPrefix(file, source+"/") {
					delete(fixture.files, file)
					fixture.files[strings.Replace(file, source, target, 1)] = data
				}
			}
			for dir := range fixture.dirs {
				if dir == source || strings.HasPrefix(dir, source+"/") {
					delete(fixture.dirs, dir)
					fixture.dirs[strings.Replace(dir, source, target, 1)] = true
				}
			}
			fixture.mu.Unlock()
			w.WriteHeader(http.StatusCreated)
		case http.MethodDelete:
			if !fixture.dirs[rel] && fixture.files[rel] == nil {
				http.NotFound(w, r)
				return
			}
			fixture.removeTree(rel)
			w.WriteHeader(http.StatusNoContent)
		default:
			w.WriteHeader(http.StatusMethodNotAllowed)
		}
	})
	server := httptest.NewServer(mux)
	t.Cleanup(server.Close)
	return server, fixture
}

func seedDAVGame(t *testing.T, fixture *davFixture) {
	t.Helper()
	sha := testSHA
	fixture.put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`))
	sav := []byte("old-sram")
	savHash := sha256.Sum256(sav)
	savMeta := map[string]any{
		"schema": 2, "kind": "sav",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": sha, "game": "合金弹头"},
		"version": 2, "device_id": "dev", "updated_at": "2026-12-09T10:00:00Z",
		"files":          map[string]any{"合金弹头.sav": map[string]any{"sha256": hex.EncodeToString(savHash[:]), "size": len(sav)}},
		"aggregate_hash": aggregateHash(map[string]metaFile{"合金弹头.sav": {SHA256: hex.EncodeToString(savHash[:]), Size: int64(len(sav))}}),
	}
	raw, _ := json.Marshal(savMeta)
	fixture.put("GBA/"+sha+"/sav/meta.json", raw)
	fixture.put("GBA/"+sha+"/sav/合金弹头.sav", sav)

	state := []byte("old-state")
	stateHash := sha256.Sum256(state)
	stateMeta := map[string]any{
		"schema": 2, "kind": "state", "core": "mgba",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": sha, "game": "合金弹头"},
		"version": 2, "device_id": "dev", "updated_at": "2026-12-09T10:00:00Z",
		"files":          map[string]any{"resume.state": map[string]any{"sha256": hex.EncodeToString(stateHash[:]), "size": len(state)}},
		"aggregate_hash": aggregateHash(map[string]metaFile{"resume.state": {SHA256: hex.EncodeToString(stateHash[:]), Size: int64(len(state))}}),
	}
	raw, _ = json.Marshal(stateMeta)
	fixture.put("GBA/"+sha+"/state/mgba/meta.json", raw)
	fixture.put("GBA/"+sha+"/state/mgba/resume.state", state)
}

func TestWebDAVBackendReadWriteThroughHTTP(t *testing.T) {
	davServer, fixture := newDAVServer(t)
	seedDAVGame(t, fixture)
	davBackend, err := webdav.New(webdav.Config{URL: davServer.URL + "/dav", MaxBody: 1 << 20})
	if err != nil {
		t.Fatal(err)
	}
	local, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	handler := New(Config{
		Store: local,
		WebBackends: []WebBackendConfig{{
			ID: "dav", Name: "DAV", Kind: "webdav", Backend: davBackend,
		}},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, "", "")
	value := decodeJSON(t, resp)
	if len(value["libraries"].([]any)) != 2 {
		t.Fatalf("backends=%+v", value)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries/dav/games", nil, "", "")
	value = decodeJSON(t, resp)
	games := value["games"].([]any)
	if len(games) != 1 || games[0].(map[string]any)["game"] != "合金弹头" {
		t.Fatalf("games=%+v", games)
	}

	// Replace the sav through the HTTP API; it must use WebDAV MKCOL/PUT/MOVE.
	savQuery := url.Values{"platform": {"GBA"}, "sha": {testSHA}}.Encode()
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/dav/sav?"+savQuery, strings.NewReader("new-sram"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["version"] != float64(3) {
		t.Fatalf("sav upload status=%d value=%+v", resp.StatusCode, value)
	}
	fixture.mu.Lock()
	savBytes := fixture.files["GBA/"+testSHA+"/sav/合金弹头.sav"]
	fixture.mu.Unlock()
	if string(savBytes) != "new-sram" {
		t.Fatalf("webdav sav=%q", savBytes)
	}

	// Replace the state through the HTTP API.
	stateQuery := url.Values{"platform": {"GBA"}, "sha": {testSHA}, "scope": {"mgba"}}.Encode()
	req, err = http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/dav/state?"+stateQuery, strings.NewReader("new-state"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["version"] != float64(3) {
		t.Fatalf("state upload status=%d value=%+v", resp.StatusCode, value)
	}

	// Delete the sav unit; it must disappear from the game and appear in trash.
	unitQuery := url.Values{
		"platform": {"GBA"}, "sha": {testSHA}, "unit": {"sav"},
	}.Encode()
	req, err = http.NewRequest(http.MethodDelete, server.URL+"/v1/web/libraries/dav/unit?"+unitQuery, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["trashed"] == "" {
		t.Fatalf("unit delete status=%d value=%+v", resp.StatusCode, value)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries/dav/trash", nil, "", "")
	value = decodeJSON(t, resp)
	if len(value["entries"].([]any)) == 0 {
		t.Fatalf("trash empty after webdav delete: %+v", value)
	}
}
