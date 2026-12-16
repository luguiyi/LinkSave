package httpapi

import (
	"encoding/json"
	"net/http"
	"net/url"
	"strings"
	"testing"
)

func deleteForTest(t *testing.T, baseURL, path string) map[string]any {
	t.Helper()
	req, err := http.NewRequest(http.MethodDelete, baseURL+path, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	if resp.StatusCode != http.StatusOK {
		resp.Body.Close()
		t.Fatalf("DELETE %s status=%d", path, resp.StatusCode)
	}
	return decodeJSON(t, resp)
}

func listTrashForTest(t *testing.T, baseURL, backendID string) []map[string]any {
	t.Helper()
	resp := request(t, http.MethodGet, baseURL+"/v1/web/libraries/"+backendID+"/trash", nil, "", "")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("trash list status=%d", resp.StatusCode)
	}
	value := decodeJSON(t, resp)
	entries := make([]map[string]any, 0)
	for _, item := range value["entries"].([]any) {
		entries = append(entries, item.(map[string]any))
	}
	return entries
}

func restoreTrashForTest(t *testing.T, baseURL, backendID, name, expected string) (*http.Response, map[string]any) {
	t.Helper()
	body, _ := json.Marshal(map[string]any{"name": name, "expected_target_revision": expected})
	req, err := http.NewRequest(http.MethodPost, baseURL+"/v1/web/libraries/"+backendID+"/trash/restore", strings.NewReader(string(body)))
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

func TestTrashMetadataAndUnitRestoreAsNewVersion(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	unitQuery := url.Values{"platform": {"GBA"}, "sha": {testSHA}, "unit": {"sav"}}.Encode()
	deleted := deleteForTest(t, server.URL, "/v1/web/libraries/local/unit?"+unitQuery)
	if deleted["ok"] != true {
		t.Fatalf("delete unit=%+v", deleted)
	}
	entries := listTrashForTest(t, server.URL, "local")
	if len(entries) != 1 {
		t.Fatalf("trash entries=%+v", entries)
	}
	entry := entries[0]
	if entry["game_name"] != "合金弹头" || entry["unit"] != "sav" || entry["version"] != float64(2) ||
		entry["file_count"] != float64(1) || entry["total_bytes"] != float64(4) ||
		entry["verified"] != true || entry["reason"] != "web_delete_unit" ||
		entry["meta_sha256"] == "" {
		t.Fatalf("trash metadata=%+v", entry)
	}
	id := entry["id"].(string)
	// Target sav no longer exists, so its expected revision is the empty string.
	resp, restored := restoreTrashForTest(t, server.URL, "local", id, "")
	if resp.StatusCode != http.StatusOK || restored["action"] != "restored" || restored["version"] != float64(2) {
		t.Fatalf("restore unit status=%d value=%+v", resp.StatusCode, restored)
	}
	data, getErr := store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if getErr != nil || string(data) != "sram" {
		t.Fatalf("restored payload=%q err=%v", data, getErr)
	}
	if got := listTrashForTest(t, server.URL, "local"); len(got) != 0 {
		t.Fatalf("trash should be empty after restore: %+v", got)
	}

	// Delete v2, create a new v1 target, then restore v2 as target v2 while
	// preserving the existing v1 in trash. A stale confirmation is rejected.
	deleteForTest(t, server.URL, "/v1/web/libraries/local/unit?"+unitQuery)
	entry = listTrashForTest(t, server.URL, "local")[0]
	id = entry["id"].(string)
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/local/sav?platform=GBA&sha="+testSHA, strings.NewReader("new-sram"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	createResp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	_ = decodeJSON(t, createResp)
	if createResp.StatusCode != http.StatusOK {
		t.Fatalf("create target sav status=%d", createResp.StatusCode)
	}
	history := listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", "")
	revision := history["revision"].(string)
	staleResp, staleValue := restoreTrashForTest(t, server.URL, "local", id, "stale-revision")
	if staleResp.StatusCode != http.StatusConflict || staleValue["error"] != "stale_confirmation" {
		t.Fatalf("stale trash restore status=%d value=%+v", staleResp.StatusCode, staleValue)
	}
	resp, restored = restoreTrashForTest(t, server.URL, "local", id, revision)
	if resp.StatusCode != http.StatusOK || restored["version"] != float64(2) {
		t.Fatalf("restore over new target status=%d value=%+v", resp.StatusCode, restored)
	}
	data, _ = store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if string(data) != "sram" {
		t.Fatalf("restored content=%q", data)
	}
	trash := listTrashForTest(t, server.URL, "local")
	if len(trash) != 1 || trash[0]["version"] != float64(1) || trash[0]["reason"] != "overwrite:trash_restore" {
		t.Fatalf("pre-restore target should be kept in trash: %+v", trash)
	}
}

func TestTrashRestoreWholeDeletedGame(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()
	deleted := deleteForTest(t, server.URL, "/v1/web/game?platform=GBA&sha="+testSHA)
	if deleted["ok"] != true {
		t.Fatalf("delete game=%+v", deleted)
	}
	entries := listTrashForTest(t, server.URL, "local")
	if len(entries) != 1 || entries[0]["game_name"] != "合金弹头" || len(entries[0]["children"].([]any)) != 2 {
		t.Fatalf("game trash entry=%+v", entries)
	}
	id := entries[0]["id"].(string)
	resp, restored := restoreTrashForTest(t, server.URL, "local", id, "")
	if resp.StatusCode != http.StatusOK || restored["action"] != "restored_game" || restored["units"] != float64(2) {
		t.Fatalf("restore game status=%d value=%+v", resp.StatusCode, restored)
	}
	gamesResp := request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/games", nil, "", "")
	games := decodeJSON(t, gamesResp)
	if games["count"] != float64(1) {
		t.Fatalf("restored games=%+v", games)
	}
	unit := games["games"].([]any)[0].(map[string]any)["units"].([]any)
	if len(unit) != 2 {
		t.Fatalf("restored units=%+v", unit)
	}
	if got := listTrashForTest(t, server.URL, "local"); len(got) != 0 {
		t.Fatalf("trash after game restore=%+v", got)
	}
}
