package httpapi

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"path"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
	linkswebdav "github.com/luguiyi/linksave-server/internal/webdav"
)

func seedSyncSource(t *testing.T, store *storage.Store, sha string) {
	t.Helper()
	if _, err := store.Mkdir("GBA/" + sha + "/sav"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); err != nil {
		t.Fatal(err)
	}
	meta := []byte(`{"schema":2,"kind":"sav","unit":{"platform":"GBA","rom_sha256":"` + sha + `","game":"同步游戏"},"version":1,"device_id":"dev","updated_at":"2026-12-14T10:00:00Z","files":{"同步游戏.sav":{"sha256":"` + strings.Repeat("a", 64) + `","size":4}}}`)
	if _, err := store.Put("GBA/"+sha+"/sav/meta.json", meta); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("GBA/"+sha+"/sav/同步游戏.sav", []byte("sram")); err != nil {
		t.Fatal(err)
	}
}

func seedSyncTargetLayout(t *testing.T, store *storage.Store) {
	t.Helper()
	if _, err := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); err != nil {
		t.Fatal(err)
	}
}

func seedSyncTargetUnit(t *testing.T, store *storage.Store, sha, version, fileSHA, payload, updatedAt string) {
	t.Helper()
	seedSyncTargetLayout(t, store)
	if _, err := store.Mkdir("GBA/" + sha + "/sav"); err != nil {
		t.Fatal(err)
	}
	meta := []byte(`{"schema":2,"kind":"sav","unit":{"platform":"GBA","rom_sha256":"` + sha + `","game":"同步游戏"},"version":` + version + `,"device_id":"old-device","updated_at":"` + updatedAt + `","files":{"同步游戏.sav":{"sha256":"` + fileSHA + `","size":` + fmt.Sprintf("%d", len(payload)) + `}}}`)
	if _, err := store.Put("GBA/"+sha+"/sav/meta.json", meta); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("GBA/"+sha+"/sav/同步游戏.sav", []byte(payload)); err != nil {
		t.Fatal(err)
	}
}

func findTrashPayload(t *testing.T, store *storage.Store, rel string) ([]byte, bool) {
	t.Helper()
	entries, err := store.List(".linksave-trash")
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if !entry.IsDir {
			continue
		}
		data, getErr := store.Get(path.Join(".linksave-trash", entry.Name, rel))
		if getErr == nil {
			return data, true
		}
	}
	return nil, false
}

func TestWebLibrarySyncCopiesAndSkipsExisting(t *testing.T) {
	sourceStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedSyncSource(t, sourceStore, testSHA)
	seedSyncTargetLayout(t, targetStore)
	handler := New(Config{
		Store: sourceStore,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "源库", Kind: "local", Backend: sourceStore},
			{ID: "b", Name: "目标库", Kind: "local", Backend: targetStore},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	r := request(t, http.MethodGet, server.URL+"/v1/web/libraries/a/sync?target=b", nil, "", "")
	value := decodeJSON(t, r)
	if r.StatusCode != http.StatusOK || value["target_ready"] != true {
		t.Fatalf("sync options status=%d value=%+v", r.StatusCode, value)
	}
	games := value["games"].([]any)
	if len(games) != 1 || games[0].(map[string]any)["game"] != "同步游戏" {
		t.Fatalf("sync games = %+v", games)
	}
	units := games[0].(map[string]any)["units"].([]any)
	if len(units) != 1 || units[0].(map[string]any)["selectable"] != true {
		t.Fatalf("sync units = %+v", units)
	}

	body, _ := json.Marshal(map[string]any{
		"target": "b",
		"items": []map[string]string{
			{"platform": "GBA", "sha": testSHA, "unit": "sav"},
		},
	})
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, r)
	if r.StatusCode != http.StatusOK {
		t.Fatalf("sync status=%d value=%+v", r.StatusCode, value)
	}
	result := value["result"].(map[string]any)
	if result["copied"] != float64(1) || result["failed"] != float64(0) {
		t.Fatalf("sync result = %+v", result)
	}
	if _, err := targetStore.Get("GBA/" + testSHA + "/sav/meta.json"); err != nil {
		t.Fatalf("target meta missing: %v", err)
	}
	if _, err := targetStore.Get("GBA/" + testSHA + "/sav/同步游戏.sav"); err != nil {
		t.Fatalf("target payload missing: %v", err)
	}

	r = request(t, http.MethodGet, server.URL+"/v1/web/libraries/a/sync?target=b", nil, "", "")
	value = decodeJSON(t, r)
	units = value["games"].([]any)[0].(map[string]any)["units"].([]any)
	if units[0].(map[string]any)["conflict"] != true || units[0].(map[string]any)["selectable"] != false {
		t.Fatalf("existing target unit must be skipped: %+v", units)
	}

	req, _ = http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, r)
	result = value["result"].(map[string]any)
	if result["copied"] != float64(0) || result["skipped"] != float64(1) {
		t.Fatalf("second sync result = %+v", result)
	}
}

func TestWebLibrarySyncRejectsReadOnlyTarget(t *testing.T) {
	sourceStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedSyncSource(t, sourceStore, testSHA)
	seedSyncTargetLayout(t, targetStore)
	handler := New(Config{
		Store: sourceStore,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "源库", Kind: "local", Backend: sourceStore},
			{ID: "b", Name: "目标库", Kind: "local", Backend: targetStore, ReadOnly: true},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	body, _ := json.Marshal(map[string]any{
		"target": "b",
		"items":  []map[string]string{{"platform": "GBA", "sha": testSHA, "unit": "sav"}},
	})
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, r)
	if r.StatusCode != http.StatusConflict || value["error"] != "read_only" {
		t.Fatalf("read-only sync status=%d value=%+v", r.StatusCode, value)
	}
	if _, err := targetStore.Get(filepath.ToSlash("GBA/" + testSHA + "/sav/meta.json")); err == nil {
		t.Fatal("read-only target must not receive files")
	}
}

func TestWebLibrarySyncRejectsTargetWithoutLayout(t *testing.T) {
	sourceStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedSyncSource(t, sourceStore, testSHA)
	handler := New(Config{
		Store: sourceStore,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "源库", Kind: "local", Backend: sourceStore},
			{ID: "b", Name: "目标库", Kind: "local", Backend: targetStore},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	r := request(t, http.MethodGet, server.URL+"/v1/web/libraries/a/sync?target=b", nil, "", "")
	value := decodeJSON(t, r)
	if r.StatusCode != http.StatusOK || value["target_ready"] != false {
		t.Fatalf("layout-less target options status=%d value=%+v", r.StatusCode, value)
	}
	body, _ := json.Marshal(map[string]any{
		"target": "b",
		"items":  []map[string]string{{"platform": "GBA", "sha": testSHA, "unit": "sav"}},
	})
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, r)
	if r.StatusCode != http.StatusConflict || value["error"] != "conflict" {
		t.Fatalf("layout-less target sync status=%d value=%+v", r.StatusCode, value)
	}
}

func TestWebLibrarySyncCopiesToWebDAV(t *testing.T) {
	sourceStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedSyncSource(t, sourceStore, testSHA)
	davServer, _ := newDAVServer(t)
	defer davServer.Close()
	target, err := linkswebdav.New(linkswebdav.Config{
		URL:     davServer.URL + "/dav",
		MaxBody: 1 << 20,
		Timeout: 2 * time.Second,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, putErr := target.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); putErr != nil {
		t.Fatal(putErr)
	}
	handler := New(Config{
		Store: sourceStore,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "源库", Kind: "local", Backend: sourceStore},
			{ID: "dav", Name: "WebDAV 目标", Kind: "webdav", Backend: target, AdminOnly: true},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	body, _ := json.Marshal(map[string]any{
		"target": "dav",
		"items":  []map[string]string{{"platform": "GBA", "sha": testSHA, "unit": "sav"}},
	})
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, r)
	if r.StatusCode != http.StatusOK || value["result"].(map[string]any)["copied"] != float64(1) {
		t.Fatalf("webdav sync status=%d value=%+v", r.StatusCode, value)
	}
	if _, getErr := target.Get("GBA/" + testSHA + "/sav/meta.json"); getErr != nil {
		t.Fatalf("webdav target meta missing: %v", getErr)
	}
	if _, getErr := target.Get("GBA/" + testSHA + "/sav/同步游戏.sav"); getErr != nil {
		t.Fatalf("webdav target payload missing: %v", getErr)
	}
}

func TestWebLibrarySyncComparesContentAndOverwritesWithTrash(t *testing.T) {
	sourceStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedSyncSource(t, sourceStore, testSHA)
	seedSyncTargetUnit(t, targetStore, testSHA, "1", strings.Repeat("b", 64), "old0", "2026-12-13T10:00:00Z")
	handler := New(Config{
		Store: sourceStore,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "源库", Kind: "local", Backend: sourceStore},
			{ID: "b", Name: "目标库", Kind: "local", Backend: targetStore},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	r := request(t, http.MethodGet, server.URL+"/v1/web/libraries/a/sync?target=b", nil, "", "")
	value := decodeJSON(t, r)
	units := value["games"].([]any)[0].(map[string]any)["units"].([]any)
	unit := units[0].(map[string]any)
	if unit["target_exists"] != true || unit["target_version"] != float64(1) {
		t.Fatalf("target metadata = %+v", unit)
	}
	if unit["identical"] != false || unit["different"] != true || unit["overwrite"] != true || unit["selectable"] != true {
		t.Fatalf("content comparison = %+v", unit)
	}
	diffs := unit["diffs"].([]any)
	if len(diffs) == 0 || diffs[0].(map[string]any)["status"] != "sha256" {
		t.Fatalf("diffs = %+v", diffs)
	}

	body, _ := json.Marshal(map[string]any{
		"target": "b",
		"items": []map[string]any{{
			"platform": "GBA", "sha": testSHA, "unit": "sav",
		}},
	})
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, r)
	result := value["result"].(map[string]any)
	if result["skipped"] != float64(1) || result["overwritten"] != float64(0) {
		t.Fatalf("no-overwrite result = %+v", result)
	}
	oldPayload, getErr := targetStore.Get("GBA/" + testSHA + "/sav/同步游戏.sav")
	if getErr != nil || string(oldPayload) != "old0" {
		t.Fatalf("target must remain unchanged without overwrite: %q %v", oldPayload, getErr)
	}

	body, _ = json.Marshal(map[string]any{
		"target": "b",
		"items": []map[string]any{{
			"platform": "GBA", "sha": testSHA, "unit": "sav", "overwrite": true,
		}},
	})
	req, _ = http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, r)
	result = value["result"].(map[string]any)
	if result["overwritten"] != float64(1) || result["failed"] != float64(0) {
		t.Fatalf("overwrite result = %+v", result)
	}
	newPayload, getErr := targetStore.Get("GBA/" + testSHA + "/sav/同步游戏.sav")
	if getErr != nil || string(newPayload) != "sram" {
		t.Fatalf("target payload after overwrite = %q %v", newPayload, getErr)
	}
	trashPayload, found := findTrashPayload(t, targetStore, path.Join("GBA", testSHA, "sav", "同步游戏.sav"))
	if !found || string(trashPayload) != "old0" {
		t.Fatalf("old target payload was not moved to trash: %q found=%v", trashPayload, found)
	}
}

func TestWebLibrarySyncSkipsIdenticalFilesDespiteMetaVersion(t *testing.T) {
	sourceStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedSyncSource(t, sourceStore, testSHA)
	seedSyncTargetUnit(t, targetStore, testSHA, "1", strings.Repeat("a", 64), "sram", "2026-12-13T10:00:00Z")
	handler := New(Config{
		Store: sourceStore,
		WebBackends: []WebBackendConfig{
			{ID: "a", Name: "源库", Kind: "local", Backend: sourceStore},
			{ID: "b", Name: "目标库", Kind: "local", Backend: targetStore},
		},
	})
	server := httptest.NewServer(handler)
	defer server.Close()

	r := request(t, http.MethodGet, server.URL+"/v1/web/libraries/a/sync?target=b", nil, "", "")
	value := decodeJSON(t, r)
	unit := value["games"].([]any)[0].(map[string]any)["units"].([]any)[0].(map[string]any)
	if unit["identical"] != true || unit["different"] != false || unit["selectable"] != false {
		t.Fatalf("identical comparison = %+v", unit)
	}

	body, _ := json.Marshal(map[string]any{
		"target": "b",
		"items": []map[string]any{{
			"platform": "GBA", "sha": testSHA, "unit": "sav", "overwrite": true,
		}},
	})
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/a/sync", bytes.NewReader(body))
	req.Header.Set(webCSRFHeader, "1")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value = decodeJSON(t, r)
	result := value["result"].(map[string]any)
	if result["skipped"] != float64(1) || result["overwritten"] != float64(0) {
		t.Fatalf("identical sync result = %+v", result)
	}
	meta, getErr := targetStore.Get("GBA/" + testSHA + "/sav/meta.json")
	if getErr != nil || !strings.Contains(string(meta), `"version":1`) {
		t.Fatalf("identical target meta should not be replaced: %s %v", meta, getErr)
	}
}
