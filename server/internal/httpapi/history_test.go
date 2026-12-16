package httpapi

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/url"
	"testing"
)

func listHistoryForTest(t *testing.T, baseURL, backendID, platform, sha, unit, scope string) map[string]any {
	t.Helper()
	query := url.Values{"platform": {platform}, "sha": {sha}, "unit": {unit}, "scope": {scope}}.Encode()
	resp := request(t, http.MethodGet, baseURL+"/v1/web/libraries/"+backendID+"/history?"+query, nil, "", "")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("history status=%d", resp.StatusCode)
	}
	return decodeJSON(t, resp)
}

func restoreHistoryForTest(t *testing.T, baseURL, backendID string, form map[string]any) (*http.Response, map[string]any) {
	t.Helper()
	body, err := json.Marshal(form)
	if err != nil {
		t.Fatal(err)
	}
	req, err := http.NewRequest(http.MethodPost, baseURL+"/v1/web/libraries/"+backendID+"/history/restore", bytes.NewReader(body))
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

func historySnapshots(t *testing.T, value map[string]any) []map[string]any {
	t.Helper()
	raw := value["snapshots"].([]any)
	out := make([]map[string]any, 0, len(raw))
	for _, item := range raw {
		out = append(out, item.(map[string]any))
	}
	return out
}

func TestHistoryRestoreAsNewVersionAndUndo(t *testing.T) {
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
			if resp.StatusCode != http.StatusOK || value["ok"] != true {
				t.Fatalf("seed sync status=%d value=%+v", resp.StatusCode, value)
			}
			history := listHistoryForTest(t, env.server.URL, "b", "GBA", testSHA, "sav", "")
			snapshots := historySnapshots(t, history)
			if len(snapshots) != 1 || snapshots[0]["version"] != float64(7) ||
				snapshots[0]["verified"] != true || snapshots[0]["reason"] != "library_import" {
				t.Fatalf("history after overwrite=%+v", history)
			}
			v7ID := snapshots[0]["id"].(string)
			revision := history["revision"].(string)

			// The source v2 was imported as target v8. Restore yesterday's v7
			// content as a new current version (v9).
			resp, restored := restoreHistoryForTest(t, env.server.URL, "b", map[string]any{
				"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
				"snapshot_id": v7ID, "expected_target_revision": revision,
			})
			if resp.StatusCode != http.StatusOK || restored["ok"] != true || restored["version"] != float64(9) {
				t.Fatalf("restore status=%d value=%+v", resp.StatusCode, restored)
			}
			meta, payload := reliabilityMeta(t, env.target, true)
			if meta.Version != 9 || payload != "old7" || meta.Files["Demo.sav"].SHA256 != sha256Hex([]byte("old7")) {
				t.Fatalf("restored active version=%d payload=%q meta=%+v", meta.Version, payload, meta.Files)
			}
			var generic map[string]any
			rawMeta, _ := env.target.Get("GBA/" + testSHA + "/sav/meta.json")
			_ = json.Unmarshal(rawMeta, &generic)
			if generic["previous_version"] != float64(8) {
				t.Fatalf("restored previous_version=%v, want 8", generic["previous_version"])
			}

			// The pre-restore v8 content is itself snapshotted, and v7 remains.
			history = listHistoryForTest(t, env.server.URL, "b", "GBA", testSHA, "sav", "")
			snapshots = historySnapshots(t, history)
			if len(snapshots) != 2 {
				t.Fatalf("history after restore=%+v", history)
			}
			var v2ID string
			for _, snapshot := range snapshots {
				if snapshot["version"] == float64(8) && snapshot["reason"] == "restore" {
					v2ID = snapshot["id"].(string)
				}
			}
			if v2ID == "" {
				t.Fatalf("history after restore lacks pre-restore v8 snapshot: %+v", snapshots)
			}

			// Undo by restoring the original imported content as v10. Stale
			// confirmations must not change it.
			oldRevision := history["revision"].(string)
			staleResp, staleValue := restoreHistoryForTest(t, env.server.URL, "b", map[string]any{
				"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
				"snapshot_id": v7ID, "expected_target_revision": "v3:stale",
			})
			if staleResp.StatusCode != http.StatusConflict || staleValue["error"] != "stale_confirmation" {
				t.Fatalf("stale restore status=%d value=%+v", staleResp.StatusCode, staleValue)
			}
			resp, undone := restoreHistoryForTest(t, env.server.URL, "b", map[string]any{
				"platform": "GBA", "sha": testSHA, "unit": "sav", "scope": "",
				"snapshot_id": v2ID, "expected_target_revision": oldRevision,
			})
			if resp.StatusCode != http.StatusOK || undone["version"] != float64(10) {
				t.Fatalf("undo status=%d value=%+v", resp.StatusCode, undone)
			}
			meta, payload = reliabilityMeta(t, env.target, true)
			if meta.Version != 10 || payload != "new2" || meta.Files["Demo.sav"].SHA256 != sha256Hex([]byte("new2")) {
				t.Fatalf("undo active version=%d payload=%q meta=%+v", meta.Version, payload, meta.Files)
			}
			history = listHistoryForTest(t, env.server.URL, "b", "GBA", testSHA, "sav", "")
			if got := len(historySnapshots(t, history)); got != 3 {
				t.Fatalf("history after undo has %d snapshots, want 3", got)
			}
		})
	}
}
