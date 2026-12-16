package httpapi

import (
	"bytes"
	"encoding/json"
	"net/http"
	"path"
	"testing"

	"github.com/luguiyi/linksave-server/internal/storage"
)

func seedConflictBackup(t *testing.T, store *storage.Store, backupName, payload string, complete bool) string {
	t.Helper()
	unitPath := "GBA/" + testSHA + "/sav"
	backupPath := path.Join(unitPath, backupName)
	if _, err := store.Mkdir(backupPath); err != nil {
		t.Fatal(err)
	}
	meta, _ := json.Marshal(map[string]any{
		"schema": 2, "kind": "sav",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": testSHA, "game": "合金弹头"},
		"version": 1, "device_id": "old", "updated_at": "2026-12-10T00:00:00Z",
		"files": map[string]any{
			"合金弹头.sav": map[string]any{"sha256": sha256Hex([]byte(payload)), "size": len(payload)},
		},
	})
	if _, err := store.Put(path.Join(backupPath, "meta.json"), meta); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Put(path.Join(backupPath, "合金弹头.sav"), []byte(payload)); err != nil {
		t.Fatal(err)
	}
	manifest, _ := json.Marshal(map[string]any{
		"schema": 1, "kind": "linksave-conflict-backup", "unit_version": 1,
		"device_id": "old", "created_at": "2026-12-16T00:00:00Z", "complete": complete,
		"files": map[string]any{
			"合金弹头.sav": map[string]any{"sha256": sha256Hex([]byte(payload)), "size": len(payload), "status": "verified"},
		},
	})
	if _, err := store.Put(path.Join(backupPath, ".linksave-conflict.json"), manifest); err != nil {
		t.Fatal(err)
	}
	return backupPath
}

func listConflictsForTest(t *testing.T, baseURL, backendID string) []map[string]any {
	t.Helper()
	resp := request(t, http.MethodGet, baseURL+"/v1/web/libraries/"+backendID+"/conflicts", nil, "", "")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("conflicts status=%d", resp.StatusCode)
	}
	value := decodeJSON(t, resp)
	out := make([]map[string]any, 0)
	for _, item := range value["entries"].([]any) {
		out = append(out, item.(map[string]any))
	}
	return out
}

func restoreConflictForTest(t *testing.T, baseURL, backendID, backupName, expected string) (*http.Response, map[string]any) {
	t.Helper()
	body, _ := json.Marshal(map[string]any{
		"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
		"backup_name": backupName, "expected_target_revision": expected,
	})
	req, err := http.NewRequest(http.MethodPost, baseURL+"/v1/web/libraries/"+backendID+"/conflicts/restore", bytes.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	return resp, decodeJSON(t, resp)
}

func TestCloudConflictListAndRestoreAsNewVersion(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	backupName := ".conflict.2026-12-16_00-00-00-test"
	backupPath := seedConflictBackup(t, store, backupName, "old-backup", true)
	entries := listConflictsForTest(t, server.URL, "local")
	if len(entries) != 1 || entries[0]["recoverable"] != true || entries[0]["complete"] != true ||
		entries[0]["backup_name"] != backupName || entries[0]["game_name"] != "合金弹头" ||
		entries[0]["unit_version"] != float64(1) {
		t.Fatalf("conflict list=%+v", entries)
	}
	history := listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", "")
	resp, restored := restoreConflictForTest(t, server.URL, "local", backupName, history["revision"].(string))
	if resp.StatusCode != http.StatusOK || restored["version"] != float64(3) {
		t.Fatalf("restore conflict status=%d value=%+v", resp.StatusCode, restored)
	}
	data, getErr := store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if getErr != nil || string(data) != "old-backup" {
		t.Fatalf("restored payload=%q err=%v", data, getErr)
	}
	if _, err := store.Get(backupPath + "/.linksave-conflict.json"); err != nil {
		t.Fatalf("conflict backup should stay discoverable after restore: %v", err)
	}
}

func TestCloudConflictIncompleteCannotRestore(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	backupName := ".conflict.2026-12-16_00-00-00-incomplete"
	seedConflictBackup(t, store, backupName, "old-backup", false)
	entries := listConflictsForTest(t, server.URL, "local")
	if len(entries) != 1 || entries[0]["recoverable"] != false || entries[0]["complete"] != false ||
		entries[0]["verification"] == "" {
		t.Fatalf("incomplete conflict list=%+v", entries)
	}
	history := listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", "")
	resp, value := restoreConflictForTest(t, server.URL, "local", backupName, history["revision"].(string))
	if resp.StatusCode != http.StatusConflict || value["error"] != "conflict_backup_incomplete" {
		t.Fatalf("incomplete restore status=%d value=%+v", resp.StatusCode, value)
	}
	data, _ := store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if string(data) != "sram" {
		t.Fatalf("incomplete restore changed active data: %q", data)
	}
}
