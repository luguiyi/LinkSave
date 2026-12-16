package httpapi

import (
	"net/http"
	"testing"
)

func TestWebAuditListsRecentEvents(t *testing.T) {
	server, _ := newWebServer(t, "", "")
	defer server.Close()
	verifyResp := request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/verify", nil, "", "")
	if verifyResp.StatusCode != http.StatusOK {
		t.Fatalf("verify status=%d", verifyResp.StatusCode)
	}
	verifyResp.Body.Close()
	resp := request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/audit?limit=10", nil, "", "")
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("audit status=%d", resp.StatusCode)
	}
	value := decodeJSON(t, resp)
	entries := value["entries"].([]any)
	if len(entries) == 0 {
		t.Fatal("audit returned no entries")
	}
	found := false
	for _, raw := range entries {
		entry := raw.(map[string]any)
		if entry["action"] == "verify_library" && entry["backend"] == "local" && entry["id"] != "" {
			found = true
		}
	}
	if !found {
		t.Fatalf("verify audit event missing: %+v", entries)
	}
	bad := request(t, http.MethodGet, server.URL+"/v1/web/libraries/local/audit?limit=0", nil, "", "")
	bad.Body.Close()
	if bad.StatusCode != http.StatusBadRequest {
		t.Fatalf("invalid limit status=%d", bad.StatusCode)
	}
}
