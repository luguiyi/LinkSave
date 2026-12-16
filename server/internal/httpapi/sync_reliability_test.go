package httpapi

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path"
	"path/filepath"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
)

func seedReliabilityUnit(t *testing.T, store *storage.Store, version uint64, device, payload string) {
	t.Helper()
	if _, err := store.Mkdir("GBA/" + testSHA + "/sav"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)); err != nil {
		t.Fatal(err)
	}
	fileSHA := sha256Hex([]byte(payload))
	meta, err := json.Marshal(map[string]any{
		"schema": 2,
		"kind":   "sav",
		"unit": map[string]any{
			"platform": "GBA", "rom_sha256": testSHA, "game": "Demo",
		},
		"version":    version,
		"device_id":  device,
		"updated_at": "2026-12-14T10:00:00Z",
		"files": map[string]any{
			"Demo.sav": map[string]any{"sha256": fileSHA, "size": len(payload)},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("GBA/"+testSHA+"/sav/meta.json", meta); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put("GBA/"+testSHA+"/sav/Demo.sav", []byte(payload)); err != nil {
		t.Fatal(err)
	}
}

type reliabilityEnv struct {
	server *httptest.Server
	source *storage.Store
	target *storage.Store
	wrap   WebBackend
}

func newReliabilityEnv(t *testing.T, withIndex bool, wrap func(WebBackend) WebBackend) reliabilityEnv {
	t.Helper()
	source, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	target, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedReliabilityUnit(t, source, 2, "seed", "new2")
	seedReliabilityUnit(t, target, 7, "old", "old7")
	var backend WebBackend = target
	if wrap != nil {
		backend = wrap(backend)
	}
	var index *indexdb.Index
	if withIndex {
		index, err = indexdb.Open(filepath.Join(t.TempDir(), "reliability.sqlite"), backend, indexdb.Options{RefreshAfter: -1})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = index.Close() })
	}
	handler := New(Config{
		Store: source,
		WebBackends: []WebBackendConfig{{
			ID: "b", Name: "target", Kind: "local", Backend: backend, Index: index,
		}},
	})
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	return reliabilityEnv{server: server, source: source, target: target, wrap: backend}
}

func reliabilityMeta(t *testing.T, store *storage.Store, active bool) (auditReliabilityMeta, string) {
	t.Helper()
	rel := "GBA/" + testSHA + "/sav/"
	var raw []byte
	var getErr *storage.Error
	if active {
		raw, getErr = store.Get(rel + "meta.json")
	} else {
		var found bool
		raw, found = findTrashPayload(t, store, rel+"meta.json")
		if !found {
			t.Fatal("meta not found in trash")
		}
	}
	if getErr != nil {
		t.Fatalf("read meta: %v", getErr)
	}
	var meta auditReliabilityMeta
	if err := json.Unmarshal(raw, &meta); err != nil {
		t.Fatal(err)
	}
	var payload []byte
	if active {
		payload, getErr = store.Get(rel + "Demo.sav")
	} else {
		payload, _ = findTrashPayload(t, store, rel+"Demo.sav")
	}
	if getErr != nil {
		t.Fatalf("read payload: %v", getErr)
	}
	return meta, string(payload)
}

type auditReliabilityMeta struct {
	Version  uint64 `json:"version"`
	DeviceID string `json:"device_id"`
	Files    map[string]struct {
		SHA256 string `json:"sha256"`
		Size   int64  `json:"size"`
	} `json:"files"`
}

func TestSyncReliabilityNormalOverwriteAndTrash(t *testing.T) {
	for _, withIndex := range []bool{false, true} {
		name := "index=false"
		if withIndex {
			name = "index=true"
		}
		t.Run(name, func(t *testing.T) {
			env := newReliabilityEnv(t, withIndex, nil)
			form := map[string]any{
				"target": "b",
				"items":  []any{syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", true)},
			}
			resp, value := postWebSync(t, env.server.URL, "local", form)
			result := value["result"].(map[string]any)
			if resp.StatusCode != http.StatusOK || value["ok"] != true ||
				result["overwritten"] != float64(1) || result["failed"] != float64(0) {
				t.Fatalf("T00 status=%d value=%+v", resp.StatusCode, value)
			}
			meta, payload := reliabilityMeta(t, env.target, true)
			if meta.Version != 8 || payload != "new2" || meta.Files["Demo.sav"].SHA256 != sha256Hex([]byte("new2")) {
				t.Fatalf("T00 active version=%d payload=%q meta=%+v", meta.Version, payload, meta.Files)
			}
			item := result["items"].([]any)[0].(map[string]any)
			if item["version"] != float64(8) || item["source_version"] != float64(2) {
				t.Fatalf("T00 import provenance in response=%+v", item)
			}
			activeMetaRaw, _ := env.target.Get("GBA/" + testSHA + "/sav/meta.json")
			var activeMetaFields map[string]json.RawMessage
			if err := json.Unmarshal(activeMetaRaw, &activeMetaFields); err != nil {
				t.Fatal(err)
			}
			var provenance map[string]any
			if err := json.Unmarshal(activeMetaFields["imported_from"], &provenance); err != nil {
				t.Fatalf("import provenance missing: %v", err)
			}
			if provenance["library_id"] != "local" || provenance["version"] != float64(2) ||
				provenance["meta_sha256"] == "" || provenance["imported_at"] == "" {
				t.Fatalf("import provenance=%+v", provenance)
			}
			oldMeta, oldPayload := reliabilityMeta(t, env.target, false)
			if oldMeta.Version != 7 || oldPayload != "old7" {
				t.Fatalf("T00 trash version=%d payload=%q", oldMeta.Version, oldPayload)
			}
		})
	}
}

type failMetaPutBackend struct {
	WebBackend
}

func (b *failMetaPutBackend) Put(rel string, data []byte) (bool, *storage.Error) {
	if strings.HasSuffix(rel, "/meta.json") {
		return false, &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: "simulated meta write failure"}
	}
	return b.WebBackend.Put(rel, data)
}

func TestSyncReliabilityMetaWriteFailureKeepsOldActive(t *testing.T) {
	for _, withIndex := range []bool{false, true} {
		name := "index=false"
		if withIndex {
			name = "index=true"
		}
		t.Run(name, func(t *testing.T) {
			env := newReliabilityEnv(t, withIndex, func(backend WebBackend) WebBackend {
				return &failMetaPutBackend{WebBackend: backend}
			})
			form := map[string]any{
				"target": "b",
				"items":  []any{syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", true)},
			}
			resp, value := postWebSync(t, env.server.URL, "local", form)
			result := value["result"].(map[string]any)
			if resp.StatusCode != http.StatusMultiStatus || value["ok"] != false || result["failed"] != float64(1) {
				t.Fatalf("T03 status=%d value=%+v", resp.StatusCode, value)
			}
			if result["overwritten"] != float64(0) {
				t.Fatalf("failed commit must not be counted as overwritten: %+v", result)
			}
			meta, payload := reliabilityMeta(t, env.target, true)
			if meta.Version != 7 || payload != "old7" {
				t.Fatalf("T03 active changed: version=%d payload=%q", meta.Version, payload)
			}
			if _, getErr := env.target.Get("GBA/" + testSHA + "/sav/meta.json"); getErr != nil {
				t.Fatalf("old active meta missing: %v", getErr)
			}
			gamesResp := request(t, http.MethodGet, env.server.URL+"/v1/web/libraries/b/games", nil, "", "")
			if gamesResp.StatusCode != http.StatusOK {
				t.Fatalf("games status=%d", gamesResp.StatusCode)
			}
			gamesValue := decodeJSON(t, gamesResp)
			if gamesValue["count"] != float64(1) {
				t.Fatalf("T03 game disappeared: %+v", gamesValue)
			}
			if _, listErr := env.target.List(".linksave-trash"); listErr == nil {
				t.Fatalf("failed stage before journal should not create trash: %v", listErr)
			} else if listErr.Status != http.StatusNotFound {
				t.Fatalf("trash list error: %v", listErr)
			}
		})
	}
}

func TestSyncReliabilitySourceBytesMismatchStopsCopy(t *testing.T) {
	for _, withIndex := range []bool{false, true} {
		name := "index=false"
		if withIndex {
			name = "index=true"
		}
		t.Run(name, func(t *testing.T) {
			env := newReliabilityEnv(t, withIndex, nil)
			if _, err := env.source.Put("GBA/"+testSHA+"/sav/Demo.sav", []byte("bad!")); err != nil {
				t.Fatal(err)
			}
			form := map[string]any{
				"target": "b",
				"items":  []any{syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", true)},
			}
			resp, value := postWebSync(t, env.server.URL, "local", form)
			result := value["result"].(map[string]any)
			if resp.StatusCode != http.StatusMultiStatus || value["ok"] != false || result["failed"] != float64(1) {
				t.Fatalf("T04 status=%d value=%+v", resp.StatusCode, value)
			}
			item := result["items"].([]any)[0].(map[string]any)
			if item["status"] != "failed" || !strings.Contains(item["detail"].(string), "SHA-256 mismatch") {
				t.Fatalf("T04 item=%+v", item)
			}
			if result["overwritten"] != float64(0) {
				t.Fatalf("T04 failed copy counted as overwritten: %+v", result)
			}
			meta, payload := reliabilityMeta(t, env.target, true)
			if meta.Version != 7 || payload != "old7" {
				t.Fatalf("T04 target changed: version=%d payload=%q", meta.Version, payload)
			}
		})
	}
}

func TestSyncReliabilityStaleConfirmationNeverOverwrites(t *testing.T) {
	for _, withIndex := range []bool{false, true} {
		name := "index=false"
		if withIndex {
			name = "index=true"
		}
		t.Run(name, func(t *testing.T) {
			env := newReliabilityEnv(t, withIndex, nil)
			staleItem := syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", true)
			seedReliabilityUnit(t, env.target, 8, "other", "now8")
			staleResp, staleValue := postWebSync(t, env.server.URL, "local", map[string]any{
				"target": "b", "items": []any{staleItem},
			})
			if staleResp.StatusCode != http.StatusConflict || staleValue["error"] != "stale_confirmation" {
				t.Fatalf("T05 status=%d value=%+v", staleResp.StatusCode, staleValue)
			}
			meta, payload := reliabilityMeta(t, env.target, true)
			if meta.Version != 8 || payload != "now8" {
				t.Fatalf("T05 stale confirmation changed target: version=%d payload=%q", meta.Version, payload)
			}
			if entries, listErr := env.target.List(".linksave-trash"); listErr == nil && len(entries) > 0 {
				t.Fatalf("T05 stale confirmation created trash: %+v", entries)
			}

			controlForm := map[string]any{
				"target": "b",
				"items":  []any{syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", false)},
			}
			controlResp, controlValue := postWebSync(t, env.server.URL, "local", controlForm)
			result := controlValue["result"].(map[string]any)
			if controlResp.StatusCode != http.StatusOK || result["skipped"] != float64(1) || result["overwritten"] != float64(0) {
				t.Fatalf("control status=%d value=%+v", controlResp.StatusCode, controlValue)
			}
			meta, payload = reliabilityMeta(t, env.target, true)
			if meta.Version != 8 || payload != "now8" {
				t.Fatalf("control changed target: version=%d payload=%q", meta.Version, payload)
			}
		})
	}
}

func TestSyncReliabilityConcurrentConfirmationsOnlyOneWins(t *testing.T) {
	env := newReliabilityEnv(t, true, nil)
	form := map[string]any{
		"target": "b",
		"items":  []any{syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", true)},
	}
	body, err := json.Marshal(form)
	if err != nil {
		t.Fatal(err)
	}
	type response struct {
		status int
		value  map[string]any
	}
	results := make(chan response, 2)
	for i := 0; i < 2; i++ {
		go func() {
			req, reqErr := http.NewRequest(http.MethodPost, env.server.URL+"/v1/web/libraries/local/sync", bytes.NewReader(body))
			if reqErr != nil {
				results <- response{status: 0}
				return
			}
			req.Header.Set(webCSRFHeader, "1")
			resp, doErr := http.DefaultClient.Do(req)
			if doErr != nil {
				results <- response{status: 0}
				return
			}
			defer resp.Body.Close()
			var value map[string]any
			_ = json.NewDecoder(resp.Body).Decode(&value)
			results <- response{status: resp.StatusCode, value: value}
		}()
	}
	first, second := <-results, <-results
	okCount, staleCount := 0, 0
	for _, result := range []response{first, second} {
		switch result.status {
		case http.StatusOK:
			okCount++
		case http.StatusConflict:
			if result.value["error"] == "stale_confirmation" {
				staleCount++
			}
		}
	}
	if okCount != 1 || staleCount != 1 {
		t.Fatalf("concurrent confirmations ok=%d stale=%d first=%+v second=%+v", okCount, staleCount, first, second)
	}
	meta, payload := reliabilityMeta(t, env.target, true)
	if meta.Version != 8 || payload != "new2" || meta.Files["Demo.sav"].SHA256 != sha256Hex([]byte(payload)) {
		t.Fatalf("concurrent result mismatch: version=%d payload=%q meta=%+v", meta.Version, payload, meta.Files)
	}
}

type failPublishMoveBackend struct {
	WebBackend
	failed bool
}

func (b *failPublishMoveBackend) MoveTree(from, to string, overwrite bool) (bool, *storage.Error) {
	if !b.failed && path.Dir(from) == path.Dir(to) &&
		strings.HasPrefix(path.Base(from), txStagePrefix) && strings.HasSuffix(from, ".new") {
		b.failed = true
		return false, &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: "simulated publish move failure"}
	}
	return b.WebBackend.MoveTree(from, to, overwrite)
}

func TestSyncReliabilityPublishFailureRestoresOldUnit(t *testing.T) {
	env := newReliabilityEnv(t, false, func(backend WebBackend) WebBackend {
		return &failPublishMoveBackend{WebBackend: backend}
	})
	form := map[string]any{
		"target": "b",
		"items":  []any{syncSelectionFromPreview(t, env.server.URL, "local", "b", "GBA", testSHA, "sav", "", true)},
	}
	resp, value := postWebSync(t, env.server.URL, "local", form)
	result := value["result"].(map[string]any)
	if resp.StatusCode != http.StatusMultiStatus || result["failed"] != float64(1) {
		t.Fatalf("publish failure status=%d value=%+v", resp.StatusCode, value)
	}
	meta, payload := reliabilityMeta(t, env.target, true)
	if meta.Version != 7 || payload != "old7" {
		t.Fatalf("publish failure did not restore old: version=%d payload=%q", meta.Version, payload)
	}
	if entries, listErr := env.target.List(".linksave-trash"); listErr == nil && len(entries) > 0 {
		t.Fatalf("rolled back replacement left trash: %+v", entries)
	}
	if entries, listErr := env.target.List(txRoot); listErr == nil && len(entries) > 0 {
		t.Fatalf("rolled back replacement left journals: %+v", entries)
	}
}

func TestSyncReliabilityStartupRecoveryRestoresOldUnit(t *testing.T) {
	source, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	target, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedReliabilityUnit(t, source, 2, "seed", "new2")
	seedReliabilityUnit(t, target, 7, "old", "old7")
	dest := "GBA/" + testSHA + "/sav"
	oldMetaRaw, getErr := target.Get(path.Join(dest, "meta.json"))
	if getErr != nil {
		t.Fatal(getErr)
	}
	stage := "GBA/" + testSHA + "/.linksave-tx-crash.new"
	if _, err := target.Mkdir(stage); err != nil {
		t.Fatal(err)
	}
	if _, err := target.Put(path.Join(stage, "Demo.sav"), []byte("new2")); err != nil {
		t.Fatal(err)
	}
	sourceMeta, _ := source.Get("GBA/" + testSHA + "/sav/meta.json")
	if _, err := target.Put(path.Join(stage, "meta.json"), sourceMeta); err != nil {
		t.Fatal(err)
	}
	trashBase := path.Join(trashRoot, "20261216T000000Z-crash")
	backup := path.Join(trashBase, dest)
	if _, err := target.Mkdir(path.Dir(backup)); err != nil {
		t.Fatal(err)
	}
	if moved, err := target.MoveTree(dest, backup, false); err != nil || !moved {
		t.Fatalf("move old to backup moved=%v err=%v", moved, err)
	}
	rec := txRecord{
		ID: "crash", Phase: txPhaseOldMoved, Target: dest, Stage: stage, Backup: backup, TrashBase: trashBase,
		HadOld: true, OldMetaHash: sha256Hex(oldMetaRaw),
	}
	if _, err := target.Mkdir(txRoot); err != nil {
		t.Fatal(err)
	}
	journal, _ := json.Marshal(rec)
	if _, err := target.Put(txJournalPath("crash"), journal); err != nil {
		t.Fatal(err)
	}

	handler := New(Config{Store: source, WebBackends: []WebBackendConfig{{
		ID: "b", Name: "target", Kind: "local", Backend: target,
	}}})
	_ = handler
	meta, payload := reliabilityMeta(t, target, true)
	if meta.Version != 7 || payload != "old7" {
		t.Fatalf("startup recovery did not restore old: version=%d payload=%q", meta.Version, payload)
	}
	if _, err := target.List(stage); err == nil || err.Status != http.StatusNotFound {
		t.Fatalf("startup recovery left staging dir: %v", err)
	}
	if _, err := target.Get(txJournalPath("crash")); err == nil {
		t.Fatal("startup recovery left transaction journal")
	}
}
