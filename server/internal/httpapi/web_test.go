package httpapi

import (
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
		"files":{"resume.state":{"sha256":"`+strings.Repeat("c", 64)+`","size":5}}}`))
	seed("GBA/"+testSHA+"/state/resume.state", []byte("hello"))
	seed("GBA/"+testSHA+"/sav/meta.json", []byte(`{
		"schema":2,"kind":"sav",
		"unit":{"platform":"GBA","rom_sha256":"`+testSHA+`","game":"合金弹头"},
		"version":2,"device_id":"rg34xx-test","updated_at":"2026-12-09T09:00:00Z",
		"files":{"合金弹头.sav":{"sha256":"`+strings.Repeat("d", 64)+`","size":4}}}`))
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
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("UI without auth status = %d", resp.StatusCode)
	}
	if header := resp.Header.Get("WWW-Authenticate"); header == "" {
		t.Fatal("missing WWW-Authenticate")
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
