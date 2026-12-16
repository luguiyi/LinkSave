package httpapi

import (
	"bytes"
	"encoding/json"
	"net/http"
	"strings"
	"testing"
)

func postHistoryAdmin(t *testing.T, baseURL, path string, body map[string]any) (*http.Response, map[string]any) {
	t.Helper()
	raw, _ := json.Marshal(body)
	req, err := http.NewRequest(http.MethodPost, baseURL+path, bytes.NewReader(raw))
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

func TestHistoryPinProtectsFromPrune(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	// Replace sav three times: history snapshots v2, v3, v4; active is v5.
	for _, payload := range []string{"v3", "v4", "v5"} {
		req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/local/sav?platform=GBA&sha="+testSHA, strings.NewReader(payload))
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
			t.Fatalf("upload status=%d", resp.StatusCode)
		}
	}
	history := listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", "")
	snapshots := historySnapshots(t, history)
	if len(snapshots) != 3 {
		t.Fatalf("snapshots=%+v", snapshots)
	}
	v3ID := ""
	for _, snapshot := range snapshots {
		if snapshot["version"] == float64(3) {
			v3ID = snapshot["id"].(string)
		}
	}
	if v3ID == "" {
		t.Fatalf("v3 snapshot missing: %+v", snapshots)
	}
	resp, pinned := postHistoryAdmin(t, server.URL, "/v1/web/libraries/local/history/pin", map[string]any{
		"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
		"snapshot_id": v3ID, "pinned": true,
	})
	if resp.StatusCode != http.StatusOK || pinned["pinned"] != true {
		t.Fatalf("pin status=%d value=%+v", resp.StatusCode, pinned)
	}
	pruneBody := map[string]any{
		"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
		"keep_last": 1, "max_age_days": 0, "max_bytes": 0, "dry_run": true,
	}
	resp, dry := postHistoryAdmin(t, server.URL, "/v1/web/libraries/local/history/prune", pruneBody)
	if resp.StatusCode != http.StatusOK || len(dry["removed"].([]any)) != 1 || dry["removed"].([]any)[0] != snapshots[2]["id"] {
		t.Fatalf("dry prune status=%d value=%+v", resp.StatusCode, dry)
	}
	if got := len(historySnapshots(t, listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", ""))); got != 3 {
		t.Fatalf("dry run removed snapshots: %d", got)
	}
	pruneBody["dry_run"] = false
	resp, pruned := postHistoryAdmin(t, server.URL, "/v1/web/libraries/local/history/prune", pruneBody)
	if resp.StatusCode != http.StatusOK || len(pruned["removed"].([]any)) != 1 || len(pruned["kept"].([]any)) != 2 {
		t.Fatalf("prune status=%d value=%+v", resp.StatusCode, pruned)
	}
	remaining := historySnapshots(t, listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", ""))
	if len(remaining) != 2 {
		t.Fatalf("remaining snapshots=%+v", remaining)
	}
	foundPinned, foundLatest := false, false
	for _, snapshot := range remaining {
		if snapshot["id"] == v3ID && snapshot["pinned"] == true {
			foundPinned = true
		}
		if snapshot["version"] == float64(4) {
			foundLatest = true
		}
	}
	if !foundPinned || !foundLatest {
		t.Fatalf("protected snapshots missing: %+v", remaining)
	}
	// Active version and its bytes are untouched.
	data, _ := store.Get("GBA/" + testSHA + "/sav/合金弹头.sav")
	if string(data) != "v5" {
		t.Fatalf("active payload=%q", data)
	}
	// Unpin: only the latest verified snapshot remains protected.
	resp, pinned = postHistoryAdmin(t, server.URL, "/v1/web/libraries/local/history/pin", map[string]any{
		"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
		"snapshot_id": v3ID, "pinned": false,
	})
	if resp.StatusCode != http.StatusOK || pinned["pinned"] != false {
		t.Fatalf("unpin status=%d value=%+v", resp.StatusCode, pinned)
	}
	resp, pruned = postHistoryAdmin(t, server.URL, "/v1/web/libraries/local/history/prune", pruneBody)
	if resp.StatusCode != http.StatusOK || len(pruned["removed"].([]any)) != 1 {
		t.Fatalf("second prune status=%d value=%+v", resp.StatusCode, pruned)
	}
	remaining = historySnapshots(t, listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "sav", ""))
	if len(remaining) != 1 || remaining[0]["version"] != float64(4) {
		t.Fatalf("final snapshots=%+v", remaining)
	}
}
