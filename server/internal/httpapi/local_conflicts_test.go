package httpapi

import (
	"archive/tar"
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"testing"
)

func buildLocalConflictPack(t *testing.T, platform, game, sha string, entries []map[string]any, payloads map[string][]byte) []byte {
	t.Helper()
	manifest := map[string]any{
		"schema": 1, "kind": "linksave-local-conflicts-pack", "created_at": "2026-12-16T10:00:00Z",
		"platform": platform, "emulator": "mgba", "game": game, "rom_sha256": sha, "entries": entries,
	}
	raw, err := json.Marshal(manifest)
	if err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	writer := tar.NewWriter(&buf)
	for name, data := range map[string][]byte{"manifest.json": raw} {
		if err := writer.WriteHeader(&tar.Header{Name: name, Mode: 0o644, Size: int64(len(data))}); err != nil {
			t.Fatal(err)
		}
		_, _ = writer.Write(data)
	}
	for name, data := range payloads {
		if err := writer.WriteHeader(&tar.Header{Name: name, Mode: 0o644, Size: int64(len(data))}); err != nil {
			t.Fatal(err)
		}
		_, _ = writer.Write(data)
	}
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func postPack(t *testing.T, endpoint string, pack []byte) (*http.Response, map[string]any) {
	t.Helper()
	req, err := http.NewRequest(http.MethodPost, endpoint, bytes.NewReader(pack))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(resp.Body)
	var value map[string]any
	_ = json.Unmarshal(body, &value)
	return resp, value
}

func TestLocalConflictPackInspectAndRestoreState(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	resume := []byte("local-conflict-resume")
	ring := []byte("local-conflict-ring")
	entries := []map[string]any{{
		"id": "e0", "unit": "state", "name": "合金弹头.conflict.2026-10-20_10-00-00",
		"created_at": "2026-10-20T10:00:00Z",
		"files": []map[string]any{
			{"name": "resume.state", "sha256": sha256Hex(resume), "size": len(resume), "archive_path": "files/e0/f0"},
			{"name": "2026-10-20_10-00-00.state", "sha256": sha256Hex(ring), "size": len(ring), "archive_path": "files/e0/f1"},
		},
	}}
	pack := buildLocalConflictPack(t, "GBA", "合金弹头", testSHA, entries, map[string][]byte{
		"files/e0/f0": resume, "files/e0/f1": ring,
	})
	inspectResp, inspected := postPack(t, server.URL+"/v1/web/libraries/local/local-conflicts/inspect", pack)
	if inspectResp.StatusCode != http.StatusOK || inspected["rom_sha256"] != testSHA {
		t.Fatalf("inspect status=%d value=%+v", inspectResp.StatusCode, inspected)
	}
	if got := inspected["entries"].([]any); len(got) != 1 || got[0].(map[string]any)["unit"] != "state" {
		t.Fatalf("unexpected inspect entries: %+v", got)
	}
	historyResp := request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/history?platform=GBA&sha="+testSHA+"&unit=state&scope=mgba", nil, "", "")
	history := decodeJSON(t, historyResp)
	revision, _ := history["revision"].(string)
	if revision == "" {
		t.Fatalf("history missing revision: %+v", history)
	}
	query := url.Values{
		"entry_id": {"e0"}, "platform": {"GBA"}, "sha": {testSHA}, "unit": {"state"},
		"scope": {"mgba"}, "expected_target_revision": {revision},
	}
	restoreResp, restored := postPack(t, server.URL+"/v1/web/libraries/local/local-conflicts/restore?"+query.Encode(), pack)
	if restoreResp.StatusCode != http.StatusOK || restored["version"] != float64(4) {
		t.Fatalf("restore status=%d value=%+v", restoreResp.StatusCode, restored)
	}
	stateDir := "GBA/" + testSHA + "/state"
	activeBytes, getErr := store.Get(stateDir + "/resume.state")
	if getErr != nil {
		t.Fatal(getErr)
	}
	if !bytes.Equal(activeBytes, resume) {
		t.Fatalf("restored active resume = %q", activeBytes)
	}
	metaBytes, getErr := store.Get(stateDir + "/meta.json")
	if getErr != nil {
		t.Fatal(getErr)
	}
	var meta map[string]any
	_ = json.Unmarshal(metaBytes, &meta)
	if meta["version"] != float64(4) || meta["previous_version"] != float64(3) || meta["device_id"] != "web-local-conflict-restore" {
		t.Fatalf("unexpected restored meta: %+v", meta)
	}
	if ringInfo := meta["ring"].(map[string]any); ringInfo["count"] != float64(1) {
		t.Fatalf("ring count not updated: %+v", ringInfo)
	}
	filesMap := meta["files"].(map[string]any)
	if len(filesMap) != 2 {
		t.Fatalf("unexpected restored files: %+v", filesMap)
	}
	secondHistory := decodeJSON(t, request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/history?platform=GBA&sha="+testSHA+"&unit=state&scope=mgba", nil, "", ""))
	snapshots, _ := secondHistory["snapshots"].([]any)
	foundOld := false
	for _, raw := range snapshots {
		if entry := raw.(map[string]any); entry["version"] == float64(3) {
			foundOld = true
		}
	}
	if !foundOld {
		t.Fatalf("pre-restore v3 not preserved in history: %+v", secondHistory)
	}
	// Stale confirmation must not touch the new active version.
	staleResp, _ := postPack(t, server.URL+"/v1/web/libraries/local/local-conflicts/restore?"+query.Encode(), pack)
	if staleResp.StatusCode != http.StatusConflict {
		t.Fatalf("stale restore status=%d", staleResp.StatusCode)
	}
}

func TestLocalConflictPackRejectsTamperedFile(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()
	original := []byte("verified-local-conflict")
	entries := []map[string]any{{
		"id": "e0", "unit": "sav", "name": "合金弹头.conflict.x.sav", "created_at": "2026-10-20T10:00:00Z",
		"files": []map[string]any{{"name": "合金弹头.conflict.x.sav", "sha256": sha256Hex(original), "size": len(original), "archive_path": "files/e0/f0"}},
	}}
	pack := buildLocalConflictPack(t, "GBA", "合金弹头", testSHA, entries, map[string][]byte{"files/e0/f0": []byte("tampered-local-conflict")})
	resp, value := postPack(t, server.URL+"/v1/web/libraries/local/local-conflicts/inspect", pack)
	if resp.StatusCode != http.StatusUnprocessableEntity || value["error"] != "integrity_mismatch" {
		t.Fatalf("tampered inspect status=%d value=%+v", resp.StatusCode, value)
	}
}
