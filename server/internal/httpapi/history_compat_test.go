package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/storage"
)

func mutateStateFormat(t *testing.T, store *storage.Store, build string) {
	t.Helper()
	rel := "GBA/" + testSHA + "/state/meta.json"
	raw, err := store.Get(rel)
	if err != nil {
		t.Fatal(err)
	}
	var fields map[string]any
	if err := json.Unmarshal(raw, &fields); err != nil {
		t.Fatal(err)
	}
	fields["core"] = "mgba"
	fields["state_format"] = map[string]any{"core": "mgba", "build": build}
	encoded, marshalErr := json.Marshal(fields)
	if marshalErr != nil {
		t.Fatal(marshalErr)
	}
	if _, err := store.Put(rel, encoded); err != nil {
		t.Fatal(err)
	}
}

func TestHistoryCompatibilityReflectsCoreFormat(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	mutateStateFormat(t, store, "build-A")
	query := "platform=GBA&sha=" + testSHA + "&scope=mgba"
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/local/state?"+query, strings.NewReader("state-new"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("state upload status=%d", resp.StatusCode)
	}
	resp.Body.Close()
	history := listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "state", "mgba")
	snapshots := historySnapshots(t, history)
	if len(snapshots) != 1 || snapshots[0]["compatibility"] != "compatible" {
		t.Fatalf("compatible history=%+v", history)
	}
	snapshotID := snapshots[0]["id"].(string)
	revision := history["revision"].(string)

	mutateStateFormat(t, store, "build-B")
	history = listHistoryForTest(t, server.URL, "local", "GBA", testSHA, "state", "mgba")
	snapshots = historySnapshots(t, history)
	if len(snapshots) != 1 || snapshots[0]["compatibility"] != "incompatible" {
		t.Fatalf("incompatible history=%+v", history)
	}
	revision = history["revision"].(string)
	resp, value := restoreHistoryForTest(t, server.URL, "local", map[string]any{
		"platform": "GBA", "sha": testSHA, "unit": "state", "scope": "mgba",
		"snapshot_id": snapshotID, "expected_target_revision": revision,
	})
	if resp.StatusCode != http.StatusConflict || value["error"] != "incompatible_unit" {
		t.Fatalf("incompatible restore status=%d value=%+v", resp.StatusCode, value)
	}
}
