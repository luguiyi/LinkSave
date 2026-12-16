package httpapi

import (
	"archive/zip"
	"bytes"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/storage"
)

func TestLibraryExportImportRoundTripWithHistory(t *testing.T) {
	sourceServer, _ := newWebServer(t, "", "")
	defer sourceServer.Close()
	req, err := http.NewRequest(http.MethodPost, sourceServer.URL+"/v1/web/libraries/local/sav?platform=GBA&sha="+testSHA, strings.NewReader("exported-v3"))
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
		t.Fatalf("seed upload status=%d", resp.StatusCode)
	}
	exportResp := request(t, http.MethodGet, sourceServer.URL+"/v1/web/libraries/local/export", nil, "", "")
	if exportResp.StatusCode != http.StatusOK {
		t.Fatalf("export status=%d", exportResp.StatusCode)
	}
	archive, err := io.ReadAll(exportResp.Body)
	exportResp.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		t.Fatalf("export is not a valid zip: %v", err)
	}
	names := map[string]bool{}
	for _, file := range reader.File {
		names[file.Name] = true
	}
	if !names["layout.json"] || !names["GBA/"+testSHA+"/sav/meta.json"] ||
		!names["GBA/"+testSHA+"/state/meta.json"] {
		t.Fatalf("export missing expected files: %v", names)
	}
	hasHistory := false
	for name := range names {
		if strings.HasPrefix(name, ".linksave-server/history/") && strings.Contains(name, "/snapshot.json") {
			hasHistory = true
		}
		if strings.HasPrefix(name, ".linksave-server/transactions") || strings.HasPrefix(name, ".linksave-trash") {
			t.Fatalf("export leaked transient/trash path: %s", name)
		}
	}
	if !hasHistory {
		t.Fatal("export must include immutable history snapshots")
	}

	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetServer := httptest.NewServer(New(Config{Store: targetStore}))
	defer targetServer.Close()
	importReq, err := http.NewRequest(http.MethodPost, targetServer.URL+"/v1/web/libraries/local/import", bytes.NewReader(archive))
	if err != nil {
		t.Fatal(err)
	}
	importReq.Header.Set(webCSRFHeader, "1")
	importResp, err := http.DefaultClient.Do(importReq)
	if err != nil {
		t.Fatal(err)
	}
	imported := decodeJSON(t, importResp)
	if importResp.StatusCode != http.StatusOK || imported["units"] != float64(2) || imported["games"] != float64(1) {
		t.Fatalf("import status=%d value=%+v", importResp.StatusCode, imported)
	}
	verifyResp := request(t, http.MethodGet, targetServer.URL+"/v1/web/libraries/local/verify", nil, "", "")
	verify := decodeJSON(t, verifyResp)
	if verify["healthy"] != true || verify["active_units"] != float64(2) || verify["history_snapshots"] != float64(1) {
		t.Fatalf("imported verify=%+v", verify)
	}
	// Importing again into a non-empty target is refused.
	secondReq, _ := http.NewRequest(http.MethodPost, targetServer.URL+"/v1/web/libraries/local/import", bytes.NewReader(archive))
	secondReq.Header.Set(webCSRFHeader, "1")
	secondResp, err := http.DefaultClient.Do(secondReq)
	if err != nil {
		t.Fatal(err)
	}
	if secondResp.StatusCode != http.StatusConflict {
		t.Fatalf("import into non-empty target status=%d", secondResp.StatusCode)
	}
	secondResp.Body.Close()
}

func TestLibraryImportRejectsTraversalAndRollsBack(t *testing.T) {
	var buffer bytes.Buffer
	writer := zip.NewWriter(&buffer)
	entry, _ := writer.Create("../escape.txt")
	_, _ = entry.Write([]byte("bad"))
	_ = writer.Close()
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetServer := httptest.NewServer(New(Config{Store: targetStore}))
	defer targetServer.Close()
	req, _ := http.NewRequest(http.MethodPost, targetServer.URL+"/v1/web/libraries/local/import", bytes.NewReader(buffer.Bytes()))
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, resp)
	if resp.StatusCode != http.StatusBadRequest || value["error"] != "bad_path" {
		t.Fatalf("traversal import status=%d value=%+v", resp.StatusCode, value)
	}
	if entries, listErr := targetStore.List(""); listErr == nil && len(entries) > 0 {
		t.Fatalf("failed import left files: %+v", entries)
	}
}

func TestLibraryImportRejectsTamperedHistorySnapshot(t *testing.T) {
	sourceServer, _ := newWebServer(t, "", "")
	defer sourceServer.Close()
	req, _ := http.NewRequest(http.MethodPost, sourceServer.URL+"/v1/web/libraries/local/sav?platform=GBA&sha="+testSHA, strings.NewReader("exported-v3"))
	req.Header.Set(webCSRFHeader, "1")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	exportResp := request(t, http.MethodGet, sourceServer.URL+"/v1/web/libraries/local/export", nil, "", "")
	archive, _ := io.ReadAll(exportResp.Body)
	exportResp.Body.Close()
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		t.Fatal(err)
	}
	var tampered bytes.Buffer
	writer := zip.NewWriter(&tampered)
	for _, file := range reader.File {
		rc, _ := file.Open()
		data, _ := io.ReadAll(rc)
		rc.Close()
		if strings.HasPrefix(file.Name, ".linksave-server/history/") && strings.HasSuffix(file.Name, "/合金弹头.sav") {
			data = []byte("bad!")
		}
		entry, _ := writer.Create(file.Name)
		_, _ = entry.Write(data)
	}
	_ = writer.Close()
	targetStore, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	targetServer := httptest.NewServer(New(Config{Store: targetStore}))
	defer targetServer.Close()
	importReq, _ := http.NewRequest(http.MethodPost, targetServer.URL+"/v1/web/libraries/local/import", bytes.NewReader(tampered.Bytes()))
	importReq.Header.Set(webCSRFHeader, "1")
	importResp, err := http.DefaultClient.Do(importReq)
	if err != nil {
		t.Fatal(err)
	}
	value := decodeJSON(t, importResp)
	if importResp.StatusCode != http.StatusUnprocessableEntity || value["error"] != "integrity_mismatch" {
		t.Fatalf("tampered history import status=%d value=%+v", importResp.StatusCode, value)
	}
	_ = filepath.WalkDir(targetStore.Root(), func(path string, entry os.DirEntry, err error) error {
		if err == nil && !entry.IsDir() {
			t.Fatalf("failed history import left file: %s", path)
		}
		return nil
	})
}
