package httpapi

import (
	"net/http"
	"strings"
	"testing"
)

func TestWebVerifyDetectsActiveAndHistoryTampering(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	getVerify := func() map[string]any {
		resp := request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/verify", nil, "", "")
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("verify status=%d", resp.StatusCode)
		}
		return decodeJSON(t, resp)
	}
	clean := getVerify()
	if clean["healthy"] != true || clean["active_units"] != float64(2) || clean["issue_count"] != float64(0) {
		t.Fatalf("clean verify=%+v", clean)
	}

	// Equal-length corruption of an active payload must be detected.
	if _, err := store.Put("GBA/"+testSHA+"/sav/合金弹头.sav", []byte("xxxx")); err != nil {
		t.Fatal(err)
	}
	corrupt := getVerify()
	if corrupt["healthy"] != false || corrupt["issue_count"] != float64(1) {
		t.Fatalf("corrupt verify=%+v", corrupt)
	}
	issue := corrupt["issues"].([]any)[0].(map[string]any)
	if issue["scope"] != "active" || issue["unit"] != "sav" || issue["code"] != "integrity_mismatch" ||
		!strings.Contains(issue["detail"].(string), "SHA-256 mismatch") {
		t.Fatalf("active issue=%+v", issue)
	}
}

func TestWebVerifyDetectsHistorySnapshotTampering(t *testing.T) {
	server, store := newWebServer(t, "", "")
	defer server.Close()
	query := "platform=GBA&sha=" + testSHA
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/local/sav?"+query, strings.NewReader("new-sram"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("seed upload status=%d", resp.StatusCode)
	}
	resp.Body.Close()
	unitPath := "GBA/" + testSHA + "/sav"
	records, listErr := listUnitSnapshots(store, unitPath)
	if listErr != nil || len(records) != 1 {
		t.Fatalf("snapshots=%+v err=%v", records, listErr)
	}
	snapshotPayload := snapshotUnitDir(unitPath, records[0].ID) + "/合金弹头.sav"
	if _, err := store.Put(snapshotPayload, []byte("xxxx")); err != nil {
		t.Fatal(err)
	}
	resp = request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/verify", nil, "", "")
	value := decodeJSON(t, resp)
	if value["healthy"] != false || value["history_snapshots"] != float64(1) || value["issue_count"] != float64(1) {
		t.Fatalf("history tamper verify=%+v", value)
	}
	issue := value["issues"].([]any)[0].(map[string]any)
	if issue["scope"] != "history" || issue["snapshot_id"] != records[0].ID || issue["code"] != "integrity_mismatch" {
		t.Fatalf("history issue=%+v", issue)
	}
}
