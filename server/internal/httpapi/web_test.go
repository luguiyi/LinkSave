package httpapi

import (
	"archive/zip"
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const testSHA = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"

func newWebServer(t *testing.T, user, pass string) (*httptest.Server, *storage.Store) {
	t.Helper()
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seed := func(rel string, data []byte) {
		t.Helper()
		parent := rel
		if index := strings.LastIndex(rel, "/"); index >= 0 {
			parent = rel[:index]
		}
		if parent != rel {
			if _, mkErr := store.Mkdir(parent); mkErr != nil {
				t.Fatalf("mkdir %s: %v", parent, mkErr)
			}
		}
		if _, putErr := store.Put(rel, data); putErr != nil {
			t.Fatalf("put %s: %v", rel, putErr)
		}
	}
	seed("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`))
	seed("GBA/"+testSHA+"/state/meta.json", []byte(`{
		"schema":2,"kind":"state","core":"mgba",
		"unit":{"platform":"GBA","rom_sha256":"`+testSHA+`","game":"合金弹头"},
		"version":3,"device_id":"rg34xx-test","updated_at":"2026-12-09T10:00:00Z",
		"ring":{"count":0,"max":10},
		"files":{"resume.state":{"sha256":"`+sha256Hex([]byte("hello"))+`","size":5}}}`))
	seed("GBA/"+testSHA+"/state/resume.state", []byte("hello"))
	seed("GBA/"+testSHA+"/sav/meta.json", []byte(`{
		"schema":2,"kind":"sav",
		"unit":{"platform":"GBA","rom_sha256":"`+testSHA+`","game":"合金弹头"},
		"version":2,"device_id":"rg34xx-test","updated_at":"2026-12-09T09:00:00Z",
		"files":{"合金弹头.sav":{"sha256":"`+sha256Hex([]byte("sram"))+`","size":4}}}`))
	seed("GBA/"+testSHA+"/sav/合金弹头.sav", []byte("sram"))

	index, err := indexdb.Open(
		filepath.Join(t.TempDir(), "index.sqlite"),
		store,
		indexdb.Options{RefreshAfter: -1},
	)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = index.Close() })

	handler := New(Config{Store: store, Index: index, Username: user, Password: pass})
	return httptest.NewServer(handler), store
}

func decodeJSON(t *testing.T, resp *http.Response) map[string]any {
	t.Helper()
	defer resp.Body.Close()
	var value map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&value); err != nil {
		t.Fatalf("decode JSON: %v", err)
	}
	return value
}

func TestWebLibrariesIncludesLocal(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, "", "")
	value := decodeJSON(t, resp)
	libraries := value["libraries"].([]any)
	if len(libraries) != 1 {
		t.Fatalf("libraries = %+v", value)
	}
	library := libraries[0].(map[string]any)
	if library["id"] != "local" || library["kind"] != "local" || library["default"] != true {
		t.Fatalf("local library = %+v", library)
	}
	if stats := library["stats"].(map[string]any); stats["games"] != float64(1) {
		t.Fatalf("local stats = %+v", stats)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/games", nil, "", "")
	value = decodeJSON(t, resp)
	if games := value["games"].([]any); len(games) != 1 {
		t.Fatalf("local scoped games = %+v", games)
	}
}

func TestWebIndexAndAssets(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/", nil, "", "")
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("index status = %d", resp.StatusCode)
	}
	if contentType := resp.Header.Get("Content-Type"); !strings.Contains(contentType, "text/html") {
		t.Fatalf("content type = %q", contentType)
	}
	if !strings.Contains(string(body), "LinkSave") {
		t.Fatalf("index does not look like the UI: %q", body[:min(len(body), 200)])
	}
	if !strings.Contains(string(body), "/assets/app.js?v="+Version) ||
		!strings.Contains(string(body), "/assets/app.css?v="+Version) {
		t.Fatalf("index does not version embedded assets: %q", body[:min(len(body), 500)])
	}
	if csp := resp.Header.Get("Content-Security-Policy"); !strings.Contains(csp, "default-src 'self'") {
		t.Fatalf("missing CSP: %q", csp)
	}

	resp = request(t, http.MethodGet, server.URL+"/assets/app.css", nil, "", "")
	body, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || len(body) == 0 {
		t.Fatalf("css status=%d len=%d", resp.StatusCode, len(body))
	}
	if contentType := resp.Header.Get("Content-Type"); !strings.Contains(contentType, "text/css") {
		t.Fatalf("css content type = %q", contentType)
	}
	if cache := resp.Header.Get("Cache-Control"); !strings.Contains(cache, "no-cache") {
		t.Fatalf("unversioned css cache = %q", cache)
	}

	resp = request(t, http.MethodGet, server.URL+"/assets/app.js?v="+Version, nil, "", "")
	body, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || len(body) == 0 {
		t.Fatalf("versioned js status=%d len=%d", resp.StatusCode, len(body))
	}
	if cache := resp.Header.Get("Cache-Control"); !strings.Contains(cache, "immutable") {
		t.Fatalf("versioned js cache = %q", cache)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/unknown", nil, "", "")
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusNotFound || value["ok"] != false {
		t.Fatalf("unknown API status=%d value=%+v", resp.StatusCode, value)
	}
}

func TestWebOverviewAndGameDetail(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/v1/web/overview", nil, "", "")
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["ok"] != true {
		t.Fatalf("overview status=%d value=%+v", resp.StatusCode, value)
	}
	stats := value["stats"].(map[string]any)
	if stats["games"] != float64(1) || stats["units"] != float64(2) || stats["files"] != float64(2) {
		t.Fatalf("stats = %+v", stats)
	}
	if stats["bytes"] != float64(9) {
		t.Fatalf("bytes = %+v", stats["bytes"])
	}
	layout := value["layout"].(map[string]any)
	if layout["app"] != "linksave" || layout["layout"] != float64(2) {
		t.Fatalf("layout = %+v", layout)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/games", nil, "", "")
	value = decodeJSON(t, resp)
	games := value["games"].([]any)
	if len(games) != 1 {
		t.Fatalf("games = %+v", games)
	}
	game := games[0].(map[string]any)
	if game["game"] != "合金弹头" || game["platform"] != "GBA" {
		t.Fatalf("game = %+v", game)
	}
	units := game["units"].([]any)
	if len(units) != 2 {
		t.Fatalf("units = %+v", units)
	}
	first := units[0].(map[string]any)
	if first["unit"] != "state" || first["version"] != float64(3) || first["scope"] != "mgba" {
		t.Fatalf("state unit = %+v", first)
	}

	resp = request(t, http.MethodGet,
		server.URL+"/v1/web/game?platform=GBA&sha="+testSHA, nil, "", "")
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("detail status = %d", resp.StatusCode)
	}
	detail := value["game"].(map[string]any)
	detailUnits := detail["units"].([]any)
	if len(detailUnits) != 2 {
		t.Fatalf("detail units = %+v", detailUnits)
	}
	if detailUnits[0].(map[string]any)["meta"] == nil {
		t.Fatalf("detail unit is missing meta: %+v", detailUnits[0])
	}
}

func TestWebDownload(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()

	path := url.QueryEscape("GBA/" + testSHA + "/state/resume.state")
	resp := request(t, http.MethodGet, server.URL+"/v1/web/download?path="+path, nil, "", "")
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || string(body) != "hello" {
		t.Fatalf("download status=%d body=%q", resp.StatusCode, body)
	}
	if disposition := resp.Header.Get("Content-Disposition"); !strings.HasPrefix(disposition, "attachment") {
		t.Fatalf("disposition = %q", disposition)
	}

	// Non-ASCII file names must not break the header.
	path = url.QueryEscape("GBA/" + testSHA + "/sav/合金弹头.sav")
	resp = request(t, http.MethodGet, server.URL+"/v1/web/download?path="+path, nil, "", "")
	body, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || string(body) != "sram" {
		t.Fatalf("sav download status=%d body=%q", resp.StatusCode, body)
	}
	if disposition := resp.Header.Get("Content-Disposition"); disposition == "" {
		t.Fatal("missing Content-Disposition")
	}
}

func TestWebDeleteRequiresHeaderAndRemovesGame(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()

	query := url.Values{"platform": {"GBA"}, "sha": {testSHA}}.Encode()
	resp := request(t, http.MethodDelete, server.URL+"/v1/web/game?"+query, nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("delete without header status = %d", resp.StatusCode)
	}
	if _, err := store.List("GBA/" + testSHA); err != nil {
		t.Fatalf("game must survive refused delete: %v", err)
	}

	req, err := http.NewRequest(http.MethodDelete, server.URL+"/v1/web/game?"+query, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["ok"] != true {
		t.Fatalf("delete status=%d value=%+v", resp.StatusCode, value)
	}
	if _, err := store.List("GBA/" + testSHA); err == nil || err.Status != 404 {
		t.Fatalf("game directory still present: %v", err)
	}
	trash, listErr := store.List(".linksave-trash")
	if listErr != nil || len(trash) != 1 || !trash[0].IsDir {
		t.Fatalf("trash entries = %+v err=%v", trash, listErr)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/games", nil, "", "")
	value = decodeJSON(t, resp)
	if value["count"] != float64(0) {
		t.Fatalf("games after delete = %+v", value)
	}
}

func TestWebPreviewImage(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()

	rel := "GBA/" + testSHA + "/state/2026-12-09_10-00-00.png"
	png := []byte("\x89PNG\r\n\x1a\npreview-bytes")
	if _, err := store.Mkdir("GBA/" + testSHA + "/state"); err != nil {
		t.Fatalf("mkdir state: %v", err)
	}
	if _, err := store.Put(rel, png); err != nil {
		t.Fatalf("put preview: %v", err)
	}

	resp := request(t, http.MethodGet,
		server.URL+"/v1/web/preview?path="+url.QueryEscape(rel), nil, "", "")
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || string(body) != string(png) {
		t.Fatalf("preview status=%d body=%q", resp.StatusCode, body)
	}
	if got := resp.Header.Get("Content-Type"); got != "image/png" {
		t.Fatalf("preview content type = %q", got)
	}
	if got := resp.Header.Get("Content-Disposition"); !strings.HasPrefix(got, "inline") {
		t.Fatalf("preview disposition = %q", got)
	}

	// A non-image file must not be served through the preview endpoint.
	nonImage := url.QueryEscape("GBA/" + testSHA + "/state/resume.state")
	resp = request(t, http.MethodGet, server.URL+"/v1/web/preview?path="+nonImage, nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusUnsupportedMediaType {
		t.Fatalf("non-image preview status = %d", resp.StatusCode)
	}
}

func TestWebUnitDeleteKeepsOtherUnits(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()

	query := url.Values{
		"platform": {"GBA"},
		"sha":      {testSHA},
		"unit":     {"state"},
		"scope":    {"mgba"},
	}.Encode()
	resp := request(t, http.MethodDelete, server.URL+"/v1/web/unit?"+query, nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("unit delete without header status = %d", resp.StatusCode)
	}
	if _, err := store.List("GBA/" + testSHA + "/state"); err != nil {
		t.Fatalf("state must survive refused delete: %v", err)
	}

	req, err := http.NewRequest(http.MethodDelete, server.URL+"/v1/web/unit?"+query, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["ok"] != true || value["unit"] != "state" {
		t.Fatalf("unit delete status=%d value=%+v", resp.StatusCode, value)
	}
	if _, err := store.List("GBA/" + testSHA + "/state"); err == nil || err.Status != 404 {
		t.Fatalf("state directory still present: %v", err)
	}
	if _, err := store.List(".linksave-trash"); err != nil {
		t.Fatalf("trash missing after unit delete: %v", err)
	}
	if _, err := store.List("GBA/" + testSHA + "/sav"); err != nil {
		t.Fatalf("battery unit must stay after state delete: %v", err)
	}

	// The detail endpoint now reports only the battery unit.
	resp = request(t, http.MethodGet,
		server.URL+"/v1/web/game?platform=GBA&sha="+testSHA, nil, "", "")
	value = decodeJSON(t, resp)
	game := value["game"].(map[string]any)
	units := game["units"].([]any)
	if len(units) != 1 || units[0].(map[string]any)["unit"] != "sav" {
		t.Fatalf("units after state delete = %+v", units)
	}

	// An unknown unit is a 404, not a silent whole-game delete.
	unknown := url.Values{
		"platform": {"GBA"},
		"sha":      {testSHA},
		"unit":     {"does-not-exist"},
	}.Encode()
	req, err = http.NewRequest(http.MethodDelete, server.URL+"/v1/web/unit?"+unknown, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusNotFound {
		t.Fatalf("unknown unit delete status = %d", resp.StatusCode)
	}
	if _, err := store.List("GBA/" + testSHA + "/sav"); err != nil {
		t.Fatalf("unknown unit delete must not touch sav: %v", err)
	}
}

func TestWebMultipleBackendsAreIsolated(t *testing.T) {
	storeA, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	storeB, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedBackend := func(store *storage.Store, sha, game string) {
		t.Helper()
		for _, dir := range []string{"", "GBA/" + sha + "/sav"} {
			if _, mkErr := store.Mkdir(dir); mkErr != nil {
				t.Fatalf("mkdir %s: %v", dir, mkErr)
			}
		}
		if _, putErr := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); putErr != nil {
			t.Fatal(putErr)
		}
		meta := []byte(`{"schema":2,"kind":"sav","unit":{"platform":"GBA","rom_sha256":"` + sha + `","game":"` + game + `"},"version":1,"device_id":"dev","updated_at":"2026-12-09T10:00:00Z","files":{"` + game + `.sav":{"sha256":"` + strings.Repeat("a", 64) + `","size":4}}}`)
		if _, putErr := store.Put("GBA/"+sha+"/sav/meta.json", meta); putErr != nil {
			t.Fatal(putErr)
		}
		if _, putErr := store.Put("GBA/"+sha+"/sav/"+game+".sav", []byte("sram")); putErr != nil {
			t.Fatal(putErr)
		}
	}
	seedBackend(storeA, testSHA, "游戏A")
	seedBackend(storeB, strings.Repeat("b", 64), "游戏B")

	handler := New(Config{
		Store: storeA,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "A", Kind: "local", Backend: storeA},
			{ID: "b", Name: "B", Kind: "local", Backend: storeB, ReadOnly: true},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/v1/web/backends", nil, "", "")
	value := decodeJSON(t, resp)
	backends := value["backends"].([]any)
	if len(backends) != 3 || value["default"] != "local" {
		t.Fatalf("backends = %+v", value)
	}
	if backends[2].(map[string]any)["read_only"] != true {
		t.Fatalf("backend b read_only = %+v", backends[2])
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, "", "")
	value = decodeJSON(t, resp)
	libraries := value["libraries"].([]any)
	if len(libraries) != 3 || libraries[0].(map[string]any)["id"] != "local" {
		t.Fatalf("libraries = %+v", value)
	}
	if stats := libraries[0].(map[string]any)["stats"].(map[string]any); stats["games"] != float64(1) {
		t.Fatalf("local stats = %+v", stats)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries/a/games", nil, "", "")
	value = decodeJSON(t, resp)
	libraryGames := value["games"].([]any)
	if len(libraryGames) != 1 || libraryGames[0].(map[string]any)["game"] != "游戏A" {
		t.Fatalf("library a games = %+v", libraryGames)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries/missing/games", nil, "", "")
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusNotFound || value["error"] != "library_not_found" {
		t.Fatalf("unknown library status=%d value=%+v", resp.StatusCode, value)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/games?backend=a", nil, "", "")
	value = decodeJSON(t, resp)
	games := value["games"].([]any)
	if len(games) != 1 || games[0].(map[string]any)["game"] != "游戏A" {
		t.Fatalf("backend a games = %+v", games)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/games?backend=b", nil, "", "")
	value = decodeJSON(t, resp)
	games = value["games"].([]any)
	if len(games) != 1 || games[0].(map[string]any)["game"] != "游戏B" {
		t.Fatalf("backend b games = %+v", games)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/games?backend=missing", nil, "", "")
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusBadRequest || value["error"] != "bad_request" {
		t.Fatalf("unknown backend status=%d value=%+v", resp.StatusCode, value)
	}

	// A read-only backend refuses deletes.
	query := url.Values{
		"backend":  {"b"},
		"platform": {"GBA"},
		"sha":      {strings.Repeat("b", 64)},
	}.Encode()
	req, err := http.NewRequest(http.MethodDelete, server.URL+"/v1/web/game?"+query, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("read-only delete status = %d", resp.StatusCode)
	}
}

func TestWebSavReplaceAndCreate(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()

	body := []byte("new-sram")
	query := url.Values{
		"platform": {"GBA"},
		"sha":      {testSHA},
	}.Encode()
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/sav?"+query, strings.NewReader(string(body)))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["action"] != "replaced" || value["version"] != float64(3) {
		t.Fatalf("sav replace status=%d value=%+v", resp.StatusCode, value)
	}
	data, getErr := store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if getErr != nil || string(data) != string(body) {
		t.Fatalf("sav content=%q err=%v", data, getErr)
	}
	raw, getErr := store.Get("GBA/" + testSHA + "/sav/meta.json")
	if getErr != nil {
		t.Fatal(getErr)
	}
	var meta savMeta
	if err := json.Unmarshal(raw, &meta); err != nil {
		t.Fatal(err)
	}
	if meta.Version != 3 || meta.Kind != "sav" || len(meta.Files) != 1 {
		t.Fatalf("meta=%+v", meta)
	}
	file := meta.Files["合金弹头.sav"]
	if file.Size != int64(len(body)) || file.SHA256 != sha256Hex(body) {
		t.Fatalf("file=%+v", file)
	}
	if meta.AggregateHash != aggregateHash(meta.Files) {
		t.Fatalf("aggregate=%s want=%s", meta.AggregateHash, aggregateHash(meta.Files))
	}
	if value["trashed"] == "" {
		t.Fatal("replace should move the old unit to trash")
	}
	if _, err := store.List("GBA/" + testSHA + "/sav"); err != nil {
		t.Fatalf("new sav missing: %v", err)
	}

	// Creating a missing sav unit under the same game. Use an index-less
	// handler so the catalog sees the removal immediately.
	if _, removeErr := store.RemoveTree("GBA/" + testSHA + "/sav"); removeErr != nil {
		t.Fatalf("remove sav: %v", removeErr)
	}
	createdServer := httptest.NewServer(New(Config{Store: store}))
	defer createdServer.Close()
	req, err = http.NewRequest(http.MethodPost, createdServer.URL+"/v1/web/sav?"+query, strings.NewReader("created-sram"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["action"] != "created" || value["version"] != float64(1) {
		t.Fatalf("sav create status=%d value=%+v", resp.StatusCode, value)
	}
	data, getErr = store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if getErr != nil || string(data) != "created-sram" {
		t.Fatalf("created sav content=%q err=%v", data, getErr)
	}

	// CSRF is required.
	req, err = http.NewRequest(http.MethodPost, server.URL+"/v1/web/sav?"+query, strings.NewReader("x"))
	if err != nil {
		t.Fatal(err)
	}
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("sav without CSRF status=%d", resp.StatusCode)
	}
}

func TestWebStateReplaceSingleFile(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()

	query := url.Values{
		"platform": {"GBA"},
		"sha":      {testSHA},
		"scope":    {"mgba"},
	}.Encode()
	body := "state-v4"
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/state?"+query, strings.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["action"] != "replaced" || value["version"] != float64(4) || value["ring"] != false {
		t.Fatalf("state replace status=%d value=%+v", resp.StatusCode, value)
	}
	data, getErr := store.Get("GBA/" + testSHA + "/state/resume.state")
	if getErr != nil || string(data) != body {
		t.Fatalf("state content=%q err=%v", data, getErr)
	}
	raw, getErr := store.Get("GBA/" + testSHA + "/state/meta.json")
	if getErr != nil {
		t.Fatal(getErr)
	}
	var meta stateMeta
	if err := json.Unmarshal(raw, &meta); err != nil {
		t.Fatal(err)
	}
	if meta.Version != 4 || meta.Kind != "state" || len(meta.Files) != 1 ||
		meta.Ring == nil || meta.Ring.Count != 0 || meta.Ring.Max != 10 {
		t.Fatalf("meta=%+v", meta)
	}
	if meta.AggregateHash != aggregateHash(meta.Files) {
		t.Fatalf("aggregate=%s want=%s", meta.AggregateHash, aggregateHash(meta.Files))
	}
	if _, err := store.List(".linksave-trash"); err != nil {
		t.Fatalf("trash missing: %v", err)
	}
}

func TestWebStateReplaceRingZip(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	sha := strings.Repeat("c", 64)
	game := "环状游戏"
	stamp := "2026-12-09_10-00-00"
	mkdirs := []string{"GBA/" + sha + "/state/mgba"}
	for _, dir := range mkdirs {
		if _, mkErr := store.Mkdir(dir); mkErr != nil {
			t.Fatalf("mkdir %s: %v", dir, mkErr)
		}
	}
	if _, putErr := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); putErr != nil {
		t.Fatal(putErr)
	}
	files := map[string][]byte{
		"resume.state":   []byte("resume-old"),
		stamp + ".state": []byte("ring-old"),
		stamp + ".png":   []byte("png-old"),
	}
	fileMeta := stateFileMap(files)
	meta := stateMeta{
		Schema:        2,
		Kind:          "state",
		Core:          json.RawMessage(`"mgba"`),
		Unit:          json.RawMessage(`{"platform":"GBA","rom_sha256":"` + sha + `","game":"` + game + `"}`),
		Version:       2,
		DeviceID:      "dev",
		UpdatedAt:     "2026-12-09T10:00:00Z",
		Files:         fileMeta,
		AggregateHash: aggregateHash(fileMeta),
		Ring:          &ringInfo{Count: 1, Max: 10},
	}
	metaBytes, _ := json.Marshal(meta)
	if _, putErr := store.Put("GBA/"+sha+"/state/mgba/meta.json", metaBytes); putErr != nil {
		t.Fatal(putErr)
	}
	for name, data := range files {
		if _, putErr := store.Put("GBA/"+sha+"/state/mgba/"+name, data); putErr != nil {
			t.Fatal(putErr)
		}
	}

	handler := New(Config{Store: store})
	server := httptest.NewServer(handler)
	defer server.Close()

	newStamp := "2026-12-09_11-00-00"
	zipBody := makeZip(t, map[string][]byte{
		"resume.state":      []byte("resume-new"),
		newStamp + ".state": []byte("ring-new"),
		newStamp + ".png":   []byte("png-new"),
	})
	query := url.Values{
		"platform": {"GBA"},
		"sha":      {sha},
		"scope":    {"mgba"},
	}.Encode()
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/state?"+query, bytes.NewReader(zipBody))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["action"] != "replaced" || value["version"] != float64(3) || value["ring"] != true {
		t.Fatalf("ring upload status=%d value=%+v", resp.StatusCode, value)
	}
	raw, getErr := store.Get("GBA/" + sha + "/state/mgba/meta.json")
	if getErr != nil {
		t.Fatal(getErr)
	}
	var newMeta stateMeta
	if err := json.Unmarshal(raw, &newMeta); err != nil {
		t.Fatal(err)
	}
	if newMeta.Version != 3 || newMeta.Ring == nil || newMeta.Ring.Count != 1 || newMeta.Ring.Max != 10 {
		t.Fatalf("ring meta=%+v", newMeta)
	}
	if len(newMeta.Files) != 3 || newMeta.Files["resume.state"].Size != int64(len("resume-new")) {
		t.Fatalf("ring files=%+v", newMeta.Files)
	}
	if string(newMeta.Core) != `"mgba"` {
		t.Fatalf("core=%s", newMeta.Core)
	}
}

func makeZip(t *testing.T, files map[string][]byte) []byte {
	t.Helper()
	var buffer bytes.Buffer
	writer := zip.NewWriter(&buffer)
	for name, data := range files {
		entry, err := writer.Create(name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := entry.Write(data); err != nil {
			t.Fatal(err)
		}
	}
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	return buffer.Bytes()
}

func TestWebStateCreateFromTemplate(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetSHA := strings.Repeat("d", 64)
	templateSHA := strings.Repeat("e", 64)
	for _, dir := range []string{
		"GBA/" + targetSHA + "/sav",
		"GBA/" + templateSHA + "/state/mgba",
	} {
		if _, mkErr := store.Mkdir(dir); mkErr != nil {
			t.Fatalf("mkdir %s: %v", dir, mkErr)
		}
	}
	if _, putErr := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); putErr != nil {
		t.Fatal(putErr)
	}
	targetSav := []byte(`{"schema":2,"kind":"sav","unit":{"platform":"GBA","rom_sha256":"` + targetSHA + `","game":"目标游戏"},"version":1,"device_id":"dev","updated_at":"2026-12-09T10:00:00Z","files":{"目标游戏.sav":{"sha256":"` + strings.Repeat("a", 64) + `","size":4}}}`)
	if _, putErr := store.Put("GBA/"+targetSHA+"/sav/meta.json", targetSav); putErr != nil {
		t.Fatal(putErr)
	}
	if _, putErr := store.Put("GBA/"+targetSHA+"/sav/目标游戏.sav", []byte("sram")); putErr != nil {
		t.Fatal(putErr)
	}
	templateFiles := map[string][]byte{"resume.state": []byte("template-state")}
	templateMeta := stateMeta{
		Schema:        2,
		Kind:          "state",
		Core:          json.RawMessage(`"mgba"`),
		Unit:          json.RawMessage(`{"platform":"GBA","rom_sha256":"` + templateSHA + `","game":"模板游戏"}`),
		Version:       1,
		DeviceID:      "dev",
		UpdatedAt:     "2026-12-09T10:00:00Z",
		Files:         stateFileMap(templateFiles),
		AggregateHash: aggregateHash(stateFileMap(templateFiles)),
	}
	templateBytes, _ := json.Marshal(templateMeta)
	if _, putErr := store.Put("GBA/"+templateSHA+"/state/mgba/meta.json", templateBytes); putErr != nil {
		t.Fatal(putErr)
	}
	if _, putErr := store.Put("GBA/"+templateSHA+"/state/mgba/resume.state", templateFiles["resume.state"]); putErr != nil {
		t.Fatal(putErr)
	}

	handler := New(Config{Store: store})
	server := httptest.NewServer(handler)
	defer server.Close()
	templatePath := "GBA/" + templateSHA + "/state/mgba"
	query := url.Values{
		"platform": {"GBA"},
		"sha":      {targetSHA},
		"template": {templatePath},
	}.Encode()
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/state?"+query, strings.NewReader("target-state"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["action"] != "created" || value["version"] != float64(1) {
		t.Fatalf("template upload status=%d value=%+v", resp.StatusCode, value)
	}
	raw, getErr := store.Get("GBA/" + targetSHA + "/state/mgba/meta.json")
	if getErr != nil {
		t.Fatal(getErr)
	}
	var meta stateMeta
	if err := json.Unmarshal(raw, &meta); err != nil {
		t.Fatal(err)
	}
	identity, err := parseUnitIdentity(meta.Unit)
	if err != nil {
		t.Fatal(err)
	}
	if identity.Game != "目标游戏" || identity.RomSHA256 != targetSHA {
		t.Fatalf("target identity=%+v", identity)
	}
	if string(meta.Core) != `"mgba"` || len(meta.Files) != 1 || meta.Files["resume.state"].Size != int64(len("target-state")) {
		t.Fatalf("target meta=%+v", meta)
	}
	if meta.Ring == nil || meta.Ring.Count != 0 || meta.Ring.Max != 10 {
		t.Fatalf("target ring=%+v", meta.Ring)
	}
}

func TestWebTrashListAndPurge(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()

	query := url.Values{"platform": {"GBA"}, "sha": {testSHA}}.Encode()
	req, err := http.NewRequest(http.MethodDelete, server.URL+"/v1/web/game?"+query, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("delete status=%d", resp.StatusCode)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/trash", nil, "", "")
	value := decodeJSON(t, resp)
	entries := value["entries"].([]any)
	if len(entries) != 1 {
		t.Fatalf("trash entries=%+v", entries)
	}
	entry := entries[0].(map[string]any)
	if entry["original"] != "GBA/"+testSHA || entry["id"] == "" {
		t.Fatalf("trash entry=%+v", entry)
	}
	name := entry["id"].(string)

	// The trash entry can be downloaded as a zip before purging.
	resp = request(t, http.MethodGet,
		server.URL+"/v1/web/trash/download?name="+url.QueryEscape(name), nil, "", "")
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("trash download status=%d", resp.StatusCode)
	}
	zipReader, err := zip.NewReader(bytes.NewReader(body), int64(len(body)))
	if err != nil {
		t.Fatalf("trash zip: %v", err)
	}
	found := false
	for _, file := range zipReader.File {
		if strings.HasSuffix(file.Name, "/sav/合金弹头.sav") {
			found = true
		}
	}
	if !found {
		t.Fatalf("trash zip does not contain the sav: %+v", zipReader.File)
	}

	// Purging requires the CSRF header.
	resp = request(t, http.MethodDelete, server.URL+"/v1/web/trash?name="+url.QueryEscape(name), nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("purge without header status=%d", resp.StatusCode)
	}

	req, err = http.NewRequest(http.MethodDelete,
		server.URL+"/v1/web/trash?name="+url.QueryEscape(name), nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, resp)
	if resp.StatusCode != http.StatusOK || value["purged"] != name {
		t.Fatalf("purge status=%d value=%+v", resp.StatusCode, value)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/trash", nil, "", "")
	value = decodeJSON(t, resp)
	if len(value["entries"].([]any)) != 0 {
		t.Fatalf("trash not empty: %+v", value)
	}
}

func TestWebEmptyRoot(t *testing.T) {
	server := newServer(t, "", "")
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/v1/web/overview", nil, "", "")
	value := decodeJSON(t, resp)
	stats := value["stats"].(map[string]any)
	if stats["games"] != float64(0) || stats["units"] != float64(0) {
		t.Fatalf("stats = %+v", stats)
	}
	warnings := value["warnings"].([]any)
	if len(warnings) == 0 {
		t.Fatal("empty root should warn that layout.json is missing")
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/games", nil, "", "")
	value = decodeJSON(t, resp)
	if value["count"] != float64(0) {
		t.Fatalf("games = %+v", value)
	}
	if games, ok := value["games"].([]any); !ok || len(games) != 0 {
		t.Fatalf("games array = %+v", value["games"])
	}
}

func TestWebAuthProtectsUIAndAPI(t *testing.T) {
	server, _ := newWebServer(t, "alice", "secret")
	defer server.Close()

	resp := request(t, http.MethodGet, server.URL+"/", nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("public UI status = %d", resp.StatusCode)
	}
	if header := resp.Header.Get("WWW-Authenticate"); header != "" {
		t.Fatal("public UI must not send a Basic challenge")
	}

	resp = request(t, http.MethodGet, server.URL+"/", nil, "alice", "secret")
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || !strings.Contains(string(body), "LinkSave") {
		t.Fatalf("UI with auth status=%d", resp.StatusCode)
	}

	resp = request(t, http.MethodGet, server.URL+"/v1/web/overview", nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("API without auth status = %d", resp.StatusCode)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/overview", nil, "alice", "secret")
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("API with auth status = %d", resp.StatusCode)
	}
}

func TestWebGameValidation(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()

	for _, query := range []string{
		"platform=GBA&sha=short",
		"platform=GBA%2Fxyz&sha=" + testSHA,
		"platform=..&sha=" + testSHA,
		"sha=" + testSHA,
	} {
		resp := request(t, http.MethodGet, server.URL+"/v1/web/game?"+query, nil, "", "")
		resp.Body.Close()
		if resp.StatusCode != http.StatusBadRequest {
			t.Fatalf("query %q status = %d", query, resp.StatusCode)
		}
	}

	missing := strings.Repeat("b", 64)
	resp := request(t, http.MethodGet,
		server.URL+"/v1/web/game?platform=GBA&sha="+missing, nil, "", "")
	resp.Body.Close()
	if resp.StatusCode != http.StatusNotFound {
		t.Fatalf("missing game status = %d", resp.StatusCode)
	}
}
