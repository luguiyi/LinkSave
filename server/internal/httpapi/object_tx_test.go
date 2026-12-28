package httpapi

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

func objectTestURL(base, rel string) string {
	return base + "/v1/objects?path=" + url.QueryEscape(rel)
}

func objectTestPut(t *testing.T, base, rel, payload string) *http.Response {
	t.Helper()
	resp := request(t, http.MethodPut, objectTestURL(base, rel), []byte(payload), "", "")
	_, _ = io.Copy(io.Discard, resp.Body)
	resp.Body.Close()
	return resp
}

func objectTestGet(t *testing.T, base, rel string) (int, []byte) {
	t.Helper()
	resp := request(t, http.MethodGet, objectTestURL(base, rel), nil, "", "")
	defer resp.Body.Close()
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		t.Fatal(err)
	}
	return resp.StatusCode, body
}

func objectTestMove(t *testing.T, base, from, to string) (*http.Response, map[string]any) {
	t.Helper()
	body, err := json.Marshal(map[string]any{"from": from, "to": to, "overwrite": true})
	if err != nil {
		t.Fatal(err)
	}
	resp, err := http.Post(base+"/v1/objects/move", "application/json", bytes.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	var value map[string]any
	raw, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	_ = json.Unmarshal(raw, &value)
	return resp, value
}

func objectTestMeta(version uint64, device, payload string) []byte {
	raw, _ := json.Marshal(map[string]any{
		"schema": 2, "kind": "sav",
		"unit":       map[string]any{"platform": "GBA", "rom_sha256": testSHA, "game": "Demo"},
		"version":    version,
		"device_id":  device,
		"updated_at": "2026-12-14T10:00:00Z",
		"files": map[string]any{
			"Demo.sav": map[string]any{"sha256": sha256Hex([]byte(payload)), "size": len(payload)},
		},
	})
	return raw
}

func TestObjectAPIRefusesDirectWritesToActiveUnit(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedReliabilityUnit(t, store, 7, "old", "old7")
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	unit := "GBA/" + testSHA + "/sav"

	for _, rel := range []string{unit + "/Demo.sav", unit + "/meta.json"} {
		resp := objectTestPut(t, server.URL, rel, "corrupt")
		if resp.StatusCode != http.StatusConflict {
			t.Fatalf("direct PUT %s status=%d, want 409", rel, resp.StatusCode)
		}
	}
	status, data := objectTestGet(t, server.URL, unit+"/Demo.sav")
	if status != http.StatusOK || string(data) != "old7" {
		t.Fatalf("active payload changed: status=%d data=%q", status, data)
	}
	status, data = objectTestGet(t, server.URL, unit+"/meta.json")
	if status != http.StatusOK || sha256Hex(data) != sha256Hex(objectTestMeta(7, "old", "old7")) {
		t.Fatalf("active meta changed: status=%d meta=%s", status, data)
	}
}

func TestObjectAPIGenericTempPutAndMoveAreNotIntercepted(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.Mkdir("GBA/abc"); err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	tempPath := "GBA/abc/hello.txt.linksave-tmp.tok"
	finalPath := "GBA/abc/hello.txt"
	if resp := objectTestPut(t, server.URL, tempPath, "hello"); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("generic temp PUT status=%d", resp.StatusCode)
	}
	if status, data := objectTestGet(t, server.URL, tempPath); status != http.StatusOK || string(data) != "hello" {
		t.Fatalf("generic temp GET status=%d data=%q", status, data)
	}
	resp, _ := objectTestMove(t, server.URL, tempPath, finalPath)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("generic MOVE status=%d", resp.StatusCode)
	}
	if status, data := objectTestGet(t, server.URL, finalPath); status != http.StatusOK || string(data) != "hello" {
		t.Fatalf("generic final GET status=%d data=%q", status, data)
	}
	if status, _ := objectTestGet(t, server.URL, tempPath); status != http.StatusNotFound {
		t.Fatalf("generic temp source should be moved, got status=%d", status)
	}
}

func TestObjectAPIPrefixedNewStateUnitSharedToken(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	unit := "ns/GBA/" + testSHA + "/state/private-generic-x"
	if _, err := store.Mkdir("ns/GBA/" + testSHA + "/state"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Mkdir(unit); err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	payload := []byte("STATE-BYTES")
	metaFiles := map[string]catalog.MetaFile{"resume.state": {SHA256: sha256Hex(payload), Size: int64(len(payload))}}
	rawMeta, _ := json.Marshal(map[string]any{
		"schema": 2, "kind": "state", "core": "mgba",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": testSHA, "game": "Demo"},
		"version": 1, "device_id": "dev", "updated_at": "2026-12-16T14:00:00Z",
		"files": metaFiles, "ring": map[string]any{"count": 0, "max": 10},
		"aggregate_hash": aggregateManifest(metaFiles),
	})
	token := "shared1"
	dataTemp := unit + "/resume.state.linksave-tmp." + token
	if resp := objectTestPut(t, server.URL, dataTemp, string(payload)); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("data temp PUT status=%d", resp.StatusCode)
	}
	if resp, value := objectTestMove(t, server.URL, dataTemp, unit+"/resume.state"); resp.StatusCode != http.StatusOK {
		t.Fatalf("data MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	metaTemp := unit + "/meta.json.linksave-tmp." + token
	if resp := objectTestPut(t, server.URL, metaTemp, string(rawMeta)); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("meta temp PUT status=%d", resp.StatusCode)
	}
	if resp, value := objectTestMove(t, server.URL, metaTemp, unit+"/meta.json"); resp.StatusCode != http.StatusOK {
		t.Fatalf("meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	if status, data := objectTestGet(t, server.URL, unit+"/resume.state"); status != http.StatusOK || !bytes.Equal(data, payload) {
		t.Fatalf("active state status=%d data=%q", status, data)
	}
	if status, _ := objectTestGet(t, server.URL, unit+"/meta.json"); status != http.StatusOK {
		t.Fatalf("active meta status=%d", status)
	}
}

func TestObjectAPIAdoptsLegacySeparateTokensForSingleFileUpload(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	unit := "GBA/" + testSHA + "/sav"
	if _, err := store.Mkdir(unit); err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	payload := "legacy-sram"
	dataTemp := unit + "/Demo.sav.linksave-tmp.old-data"
	if resp := objectTestPut(t, server.URL, dataTemp, payload); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("legacy data temp PUT status=%d", resp.StatusCode)
	}
	if resp, value := objectTestMove(t, server.URL, dataTemp, unit+"/Demo.sav"); resp.StatusCode != http.StatusOK {
		t.Fatalf("legacy data MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	metaTemp := unit + "/meta.json.linksave-tmp.new-meta"
	if resp := objectTestPut(t, server.URL, metaTemp, string(objectTestMeta(1, "legacy-cli", payload))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("legacy meta temp PUT status=%d", resp.StatusCode)
	}
	if resp, value := objectTestMove(t, server.URL, metaTemp, unit+"/meta.json"); resp.StatusCode != http.StatusOK {
		t.Fatalf("legacy meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	if status, data := objectTestGet(t, server.URL, unit+"/Demo.sav"); status != http.StatusOK || string(data) != payload {
		t.Fatalf("legacy active payload status=%d data=%q", status, data)
	}
	if status, _ := objectTestGet(t, server.URL, unit+"/meta.json"); status != http.StatusOK {
		t.Fatalf("legacy active meta status=%d", status)
	}
}

func TestObjectAPITempMoveCommitsWholeUnitAndRejectsStaleBase(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedReliabilityUnit(t, store, 7, "old", "old7")
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	unit := "GBA/" + testSHA + "/sav"

	// Two clients both read v7 and stage their replacement data.
	for _, item := range []struct{ token, payload string }{{"A1", "aaa8"}, {"B1", "bbb8"}} {
		if resp := objectTestPut(t, server.URL, unit+"/Demo.sav.linksave-tmp."+item.token, item.payload); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
			t.Fatalf("temp data PUT %s status=%d", item.token, resp.StatusCode)
		}
	}
	// A moves its data first, then stops before writing its manifest.
	resp, _ := objectTestMove(t, server.URL, unit+"/Demo.sav.linksave-tmp.A1", unit+"/Demo.sav")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("A data MOVE status=%d", resp.StatusCode)
	}
	_, activeData := objectTestGet(t, server.URL, unit+"/Demo.sav")
	if string(activeData) != "old7" {
		t.Fatalf("staged data must not change active unit, got %q", activeData)
	}

	// B completes a whole unit before A sends its manifest.
	if resp := objectTestPut(t, server.URL, unit+"/meta.json.linksave-tmp.B1", string(objectTestMeta(8, "B", "bbb8"))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("B meta temp PUT status=%d", resp.StatusCode)
	}
	resp, _ = objectTestMove(t, server.URL, unit+"/Demo.sav.linksave-tmp.B1", unit+"/Demo.sav")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("B data MOVE status=%d", resp.StatusCode)
	}
	resp, _ = objectTestMove(t, server.URL, unit+"/meta.json.linksave-tmp.B1", unit+"/meta.json")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("B meta MOVE status=%d", resp.StatusCode)
	}
	_, activeData = objectTestGet(t, server.URL, unit+"/Demo.sav")
	_, activeMeta := objectTestGet(t, server.URL, unit+"/meta.json")
	if string(activeData) != "bbb8" || !bytes.Contains(activeMeta, []byte(`"device_id":"B"`)) {
		t.Fatalf("B commit not active: data=%q meta=%s", activeData, activeMeta)
	}

	// A now tries to commit against its stale v7 base. It must be refused and
	// B's complete data+manifest must stay intact.
	if resp := objectTestPut(t, server.URL, unit+"/meta.json.linksave-tmp.A1", string(objectTestMeta(8, "A", "aaa8"))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("A meta temp PUT status=%d", resp.StatusCode)
	}
	resp, value := objectTestMove(t, server.URL, unit+"/meta.json.linksave-tmp.A1", unit+"/meta.json")
	if resp.StatusCode != http.StatusConflict || value["error"] != "stale_base" {
		t.Fatalf("stale A meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	_, activeData = objectTestGet(t, server.URL, unit+"/Demo.sav")
	_, activeMeta = objectTestGet(t, server.URL, unit+"/meta.json")
	if string(activeData) != "bbb8" || !bytes.Contains(activeMeta, []byte(`"device_id":"B"`)) {
		t.Fatalf("stale commit damaged B: data=%q meta=%s", activeData, activeMeta)
	}
	var meta auditReliabilityMeta
	if err := json.Unmarshal(activeMeta, &meta); err != nil {
		t.Fatal(err)
	}
	if meta.Files["Demo.sav"].SHA256 != sha256Hex([]byte(activeData)) {
		t.Fatalf("active hash mismatch: meta=%+v payload=%q", meta.Files, activeData)
	}
}

func TestObjectAPIInterruptedStagedUploadLeavesOldActiveAfterRestart(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedReliabilityUnit(t, store, 7, "old", "old7")
	server := httptest.NewServer(New(Config{Store: store}))
	unit := "GBA/" + testSHA + "/sav"
	if resp := objectTestPut(t, server.URL, unit+"/Demo.sav.linksave-tmp.C1", "ccc8"); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("temp PUT status=%d", resp.StatusCode)
	}
	resp, _ := objectTestMove(t, server.URL, unit+"/Demo.sav.linksave-tmp.C1", unit+"/Demo.sav")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("data MOVE status=%d", resp.StatusCode)
	}
	server.Close()

	restarted := httptest.NewServer(New(Config{Store: store}))
	defer restarted.Close()
	_, activeData := objectTestGet(t, restarted.URL, unit+"/Demo.sav")
	_, activeMeta := objectTestGet(t, restarted.URL, unit+"/meta.json")
	if string(activeData) != "old7" || !bytes.Contains(activeMeta, []byte(`"version":7`)) {
		t.Fatalf("restart exposed staged data: data=%q meta=%s", activeData, activeMeta)
	}
	if entries, listErr := store.List(objectPendingRoot); listErr == nil && len(entries) > 0 {
		t.Fatalf("restart left pending upload staging: %+v", entries)
	}
}

func TestObjectAPIMoveCommitPreservesForceBackupDirectory(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	seedReliabilityUnit(t, store, 7, "old", "old7")
	unit := "GBA/" + testSHA + "/sav"
	backupDir := unit + "/.conflict.2026-12-16_00-00-00"
	if _, err := store.Mkdir(backupDir); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put(backupDir+"/Demo.sav", []byte("old7")); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put(backupDir+"/meta.json", objectTestMeta(7, "old", "old7")); err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	if resp := objectTestPut(t, server.URL, unit+"/Demo.sav.linksave-tmp.F1", "fff8"); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("temp data PUT status=%d", resp.StatusCode)
	}
	if resp := objectTestPut(t, server.URL, unit+"/meta.json.linksave-tmp.F1", string(objectTestMeta(8, "F", "fff8"))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("temp meta PUT status=%d", resp.StatusCode)
	}
	if resp, _ := objectTestMove(t, server.URL, unit+"/Demo.sav.linksave-tmp.F1", unit+"/Demo.sav"); resp.StatusCode != http.StatusOK {
		t.Fatalf("data MOVE status=%d", resp.StatusCode)
	}
	if resp, value := objectTestMove(t, server.URL, unit+"/meta.json.linksave-tmp.F1", unit+"/meta.json"); resp.StatusCode != http.StatusOK {
		t.Fatalf("meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	backup, getErr := store.Get(backupDir + "/Demo.sav")
	if getErr != nil || string(backup) != "old7" {
		t.Fatalf("force backup was not preserved in active unit: %q err=%v", backup, getErr)
	}
}

func objectTestStateMeta(version uint64, device string, files map[string][]byte) []byte {
	metaFiles := make(map[string]catalog.MetaFile, len(files))
	ringCount := 0
	for name, payload := range files {
		metaFiles[name] = catalog.MetaFile{SHA256: sha256Hex(payload), Size: int64(len(payload))}
		if name != "resume.state" {
			ringCount++
		}
	}
	raw, _ := json.Marshal(map[string]any{
		"schema": 2, "kind": "state", "core": "mgba",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": testSHA, "game": "Demo"},
		"version": version, "device_id": device, "updated_at": "2026-12-28T10:00:00Z",
		"files": metaFiles, "ring": map[string]any{"count": ringCount, "max": 10},
		"aggregate_hash": aggregateManifest(metaFiles),
	})
	return raw
}

func objectTestStageAndMove(t *testing.T, base, unit, name, token string, payload []byte) {
	t.Helper()
	temp := unit + "/" + name + ".linksave-tmp." + token
	if resp := objectTestPut(t, base, temp, string(payload)); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("temp PUT %s status=%d", name, resp.StatusCode)
	}
	if resp, value := objectTestMove(t, base, temp, unit+"/"+name); resp.StatusCode != http.StatusOK {
		t.Fatalf("data MOVE %s status=%d value=%+v", name, resp.StatusCode, value)
	}
}

func TestObjectAPIIncrementalMoveReusesUnchangedActiveFiles(t *testing.T) {
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(New(Config{Store: store}))
	defer server.Close()
	unit := "GBA/" + testSHA + "/state/mgba"
	resumeV1 := []byte("resume-v1")
	ring0Name := "2026-10-20_10-00-00.state"
	ring1Name := "2026-10-20_10-00-01.state"
	ring0 := []byte("ring-00-old")
	ring1 := []byte("ring-01-old")
	full := map[string][]byte{
		"resume.state": resumeV1,
		ring0Name:      ring0,
		ring1Name:      ring1,
	}

	// Initial full upload of a multi-file state unit.
	fullToken := "full1"
	for _, name := range []string{"resume.state", ring0Name, ring1Name} {
		objectTestStageAndMove(t, server.URL, unit, name, fullToken, full[name])
	}
	metaTemp := unit + "/meta.json.linksave-tmp." + fullToken
	if resp := objectTestPut(t, server.URL, metaTemp, string(objectTestStateMeta(1, "dev-a", full))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("meta temp PUT status=%d", resp.StatusCode)
	}
	if resp, value := objectTestMove(t, server.URL, metaTemp, unit+"/meta.json"); resp.StatusCode != http.StatusOK {
		t.Fatalf("initial meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}

	// Incremental push: only resume.state changed; ring files stay in the active unit.
	resumeV2 := []byte("resume-v2")
	v2 := map[string][]byte{"resume.state": resumeV2, ring0Name: ring0, ring1Name: ring1}
	incToken := "inc2"
	objectTestStageAndMove(t, server.URL, unit, "resume.state", incToken, resumeV2)
	metaTemp = unit + "/meta.json.linksave-tmp." + incToken
	if resp := objectTestPut(t, server.URL, metaTemp, string(objectTestStateMeta(2, "dev-a", v2))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("incremental meta temp PUT status=%d", resp.StatusCode)
	}
	resp, value := objectTestMove(t, server.URL, metaTemp, unit+"/meta.json")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("incremental meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	active, verifyErr := readVerifiedUnit(store, unit)
	if verifyErr != nil {
		t.Fatalf("active unit after incremental commit: %v", verifyErr)
	}
	if active.doc.Version != 2 {
		t.Fatalf("active version=%d, want 2", active.doc.Version)
	}
	for name, want := range v2 {
		if got, ok := active.files[name]; !ok || !bytes.Equal(got, want) {
			t.Fatalf("active %s=%q, want %q", name, got, want)
		}
	}

	// A later incremental push that only changes one ring state must also keep
	// the other unchanged active files intact.
	ring1V3 := []byte("ring-01-new")
	v3 := map[string][]byte{"resume.state": resumeV2, ring0Name: ring0, ring1Name: ring1V3}
	incToken = "inc3"
	objectTestStageAndMove(t, server.URL, unit, ring1Name, incToken, ring1V3)
	metaTemp = unit + "/meta.json.linksave-tmp." + incToken
	if resp := objectTestPut(t, server.URL, metaTemp, string(objectTestStateMeta(3, "dev-a", v3))); resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		t.Fatalf("ring incremental meta temp PUT status=%d", resp.StatusCode)
	}
	resp, value = objectTestMove(t, server.URL, metaTemp, unit+"/meta.json")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("ring incremental meta MOVE status=%d value=%+v", resp.StatusCode, value)
	}
	active, verifyErr = readVerifiedUnit(store, unit)
	if verifyErr != nil {
		t.Fatalf("active unit after ring incremental commit: %v", verifyErr)
	}
	if active.doc.Version != 3 {
		t.Fatalf("active version=%d, want 3", active.doc.Version)
	}
	for name, want := range v3 {
		if got, ok := active.files[name]; !ok || !bytes.Equal(got, want) {
			t.Fatalf("active %s=%q, want %q", name, got, want)
		}
	}
}
