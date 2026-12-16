package httpapi

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"encoding/xml"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/luguiyi/linksave-server/internal/auth"
	linkss3 "github.com/luguiyi/linksave-server/internal/s3"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const fakeS3Bucket = "test-bucket"

type fakeS3 struct {
	mu     sync.Mutex
	files  map[string][]byte
	server *httptest.Server
}

func newFakeS3(t *testing.T) *fakeS3 {
	t.Helper()
	f := &fakeS3{files: map[string][]byte{}}
	f.server = httptest.NewServer(http.HandlerFunc(f.handle))
	t.Cleanup(f.server.Close)
	return f
}

func (f *fakeS3) url() string { return f.server.URL }

func (f *fakeS3) put(key string, data []byte) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.files[key] = append([]byte(nil), data...)
}

func (f *fakeS3) get(key string) []byte {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]byte(nil), f.files[key]...)
}

func xmlEscape(value string) string {
	replacer := strings.NewReplacer("&", "&amp;", "<", "&lt;", ">", "&gt;")
	return replacer.Replace(value)
}

func writeS3Error(w http.ResponseWriter, status int, code string) {
	w.Header().Set("Content-Type", "application/xml")
	w.WriteHeader(status)
	_, _ = fmt.Fprintf(w, "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>%s</Code><Message>mock %s</Message></Error>", code, code)
}

func (f *fakeS3) list(w http.ResponseWriter, r *http.Request) {
	query := r.URL.Query()
	prefix := query.Get("prefix")
	delimiter := query.Get("delimiter")
	maxKeys, _ := strconv.Atoi(query.Get("max-keys"))
	if maxKeys <= 0 {
		maxKeys = 1000
	}
	offset, _ := strconv.Atoi(query.Get("continuation-token"))
	keys := make([]string, 0, len(f.files))
	for key := range f.files {
		if strings.HasPrefix(key, prefix) {
			keys = append(keys, key)
		}
	}
	sort.Strings(keys)
	type item struct {
		sortKey string
		object  string
		prefix  string
	}
	items := make([]item, 0, len(keys))
	seenPrefix := map[string]bool{}
	for _, key := range keys {
		rest := strings.TrimPrefix(key, prefix)
		if delimiter != "" {
			if rest == "" {
				items = append(items, item{sortKey: key, object: key})
				continue
			}
			if index := strings.Index(rest, delimiter); index >= 0 {
				common := prefix + rest[:index+len(delimiter)]
				if !seenPrefix[common] {
					seenPrefix[common] = true
					items = append(items, item{sortKey: common, prefix: common})
				}
				continue
			}
		}
		items = append(items, item{sortKey: key, object: key})
	}
	sort.Slice(items, func(i, j int) bool { return items[i].sortKey < items[j].sortKey })
	start := offset
	if start > len(items) {
		start = len(items)
	}
	end := start + maxKeys
	truncated := end < len(items)
	if end > len(items) {
		end = len(items)
	}
	page := items[start:end]
	w.Header().Set("Content-Type", "application/xml")
	w.WriteHeader(http.StatusOK)
	_, _ = fmt.Fprintf(w, "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>%s</Name><Prefix>%s</Prefix><KeyCount>%d</KeyCount><MaxKeys>%d</MaxKeys><IsTruncated>%t</IsTruncated>",
		fakeS3Bucket, xmlEscape(prefix), len(page), maxKeys, truncated)
	if truncated {
		_, _ = fmt.Fprintf(w, "<NextContinuationToken>%d</NextContinuationToken>", end)
	}
	for _, entry := range page {
		if entry.object != "" {
			_, _ = fmt.Fprintf(w, "<Contents><Key>%s</Key><LastModified>2026-01-02T03:04:05.000Z</LastModified><Size>%d</Size></Contents>", xmlEscape(entry.object), len(f.files[entry.object]))
		} else {
			_, _ = fmt.Fprintf(w, "<CommonPrefixes><Prefix>%s</Prefix></CommonPrefixes>", xmlEscape(entry.prefix))
		}
	}
	_, _ = fmt.Fprint(w, "</ListBucketResult>")
}

func (f *fakeS3) handle(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	key := strings.TrimPrefix(r.URL.Path, "/"+fakeS3Bucket)
	key = strings.TrimPrefix(key, "/")
	bucketLevel := key == ""
	switch r.Method {
	case http.MethodHead:
		if bucketLevel {
			w.WriteHeader(http.StatusOK)
			return
		}
		data, ok := f.files[key]
		if !ok {
			w.WriteHeader(http.StatusNotFound)
			return
		}
		w.Header().Set("Content-Length", strconv.Itoa(len(data)))
		w.Header().Set("Last-Modified", "Fri, 02 Jan 2026 03:04:05 GMT")
		w.WriteHeader(http.StatusOK)
	case http.MethodGet:
		if bucketLevel && r.URL.Query().Get("list-type") == "2" {
			f.list(w, r)
			return
		}
		data, ok := f.files[key]
		if !ok {
			writeS3Error(w, http.StatusNotFound, "NoSuchKey")
			return
		}
		w.Header().Set("Content-Type", "application/octet-stream")
		w.Header().Set("Content-Length", strconv.Itoa(len(data)))
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write(data)
	case http.MethodPut:
		if source := r.Header.Get("x-amz-copy-source"); source != "" {
			decoded, err := url.PathUnescape(source)
			if err != nil {
				writeS3Error(w, http.StatusBadRequest, "InvalidArgument")
				return
			}
			sourceKey := strings.TrimPrefix(decoded, "/"+fakeS3Bucket+"/")
			data, ok := f.files[sourceKey]
			if !ok {
				writeS3Error(w, http.StatusNotFound, "NoSuchKey")
				return
			}
			f.files[key] = append([]byte(nil), data...)
			w.Header().Set("Content-Type", "application/xml")
			w.WriteHeader(http.StatusOK)
			_, _ = fmt.Fprint(w, "<CopyObjectResult><ETag>\"mock\"</ETag></CopyObjectResult>")
			return
		}
		data, _ := io.ReadAll(r.Body)
		f.files[key] = data
		w.WriteHeader(http.StatusOK)
	case http.MethodDelete:
		delete(f.files, key)
		w.WriteHeader(http.StatusNoContent)
	case http.MethodPost:
		if _, ok := r.URL.Query()["delete"]; !ok {
			writeS3Error(w, http.StatusBadRequest, "InvalidRequest")
			return
		}
		var deleteRequest struct {
			Objects []struct {
				Key string `xml:"Key"`
			} `xml:"Object"`
		}
		body, _ := io.ReadAll(r.Body)
		if err := xml.Unmarshal(body, &deleteRequest); err != nil {
			writeS3Error(w, http.StatusBadRequest, "MalformedXML")
			return
		}
		for _, object := range deleteRequest.Objects {
			delete(f.files, object.Key)
		}
		w.Header().Set("Content-Type", "application/xml")
		w.WriteHeader(http.StatusOK)
		_, _ = fmt.Fprint(w, `<DeleteResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"></DeleteResult>`)
	default:
		writeS3Error(w, http.StatusBadRequest, "InvalidRequest")
	}
}

func s3CreateBody(fake *fakeS3) map[string]any {
	return map[string]any{
		"name":            "My S3",
		"endpoint":        fake.url(),
		"region":          "us-east-1",
		"bucket":          fakeS3Bucket,
		"prefix":          "/linksave",
		"access_key":      "ak-test",
		"secret_key":      "s3-secret-pass",
		"path_style":      "on",
		"timeout_seconds": 10,
	}
}

func doJSONRequest(t *testing.T, method, target string, payload any, headers map[string]string) (*http.Response, []byte) {
	t.Helper()
	var body io.Reader
	if payload != nil {
		raw, err := json.Marshal(payload)
		if err != nil {
			t.Fatal(err)
		}
		body = bytes.NewReader(raw)
	}
	req, err := http.NewRequest(method, target, body)
	if err != nil {
		t.Fatal(err)
	}
	if payload != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	for name, value := range headers {
		req.Header.Set(name, value)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	raw, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	return resp, raw
}

func TestS3AdminCRUDAndPersistence(t *testing.T) {
	base := t.TempDir()
	adminStore, err := storage.New(filepath.Join(base, "admin"), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	configPath := filepath.Join(base, "libraries.json")
	handler := New(Config{Store: adminStore, LibrariesPath: configPath})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()
	fake := newFakeS3(t)

	resp, raw := doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3", s3CreateBody(fake), map[string]string{webCSRFHeader: "1"})
	var value map[string]any
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("create status=%d body=%s", resp.StatusCode, raw)
	}
	if strings.Contains(string(raw), "s3-secret-pass") {
		t.Fatalf("create response leaked secret: %s", raw)
	}
	library := value["library"].(map[string]any)
	id, _ := library["id"].(string)
	if id == "" || library["name"] != "My S3" || library["kind"] != "s3" ||
		library["bucket"] != fakeS3Bucket || library["has_secret_key"] != true ||
		library["secret_key_source"] != "config" {
		t.Fatalf("created library=%+v", library)
	}

	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/s3", nil, nil)
	if resp.StatusCode != http.StatusOK || strings.Contains(string(raw), "s3-secret-pass") {
		t.Fatalf("list status=%d body=%s", resp.StatusCode, raw)
	}
	_ = json.Unmarshal(raw, &value)
	if len(value["libraries"].([]any)) != 1 {
		t.Fatalf("listed S3 libraries=%+v", value)
	}
	if value["libraries"].([]any)[0].(map[string]any)["secret_key_env"] != "" {
		t.Fatalf("unexpected env field: %+v", value)
	}

	// Same secret must never leak through the generic library listing.
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, nil)
	if resp.StatusCode != http.StatusOK || strings.Contains(string(raw), "s3-secret-pass") {
		t.Fatalf("global libraries status=%d body=%s", resp.StatusCode, raw)
	}
	_ = json.Unmarshal(raw, &value)
	if len(value["libraries"].([]any)) != 2 {
		t.Fatalf("global libraries=%+v", value)
	}
	if !strings.Contains(mustRead(t, configPath), "s3-secret-pass") || !strings.Contains(mustRead(t, configPath), `"kind": "s3"`) {
		t.Fatalf("config not persisted: %s", mustRead(t, configPath))
	}

	// Connection test performs only a lightweight bucket probe.
	resp, raw = doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3/"+id+"/test", nil, map[string]string{webCSRFHeader: "1"})
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK || value["ok"] != true || value["status"] != "online" {
		t.Fatalf("test connection status=%d body=%s", resp.StatusCode, raw)
	}

	// Editing with an empty secret keeps the stored secret.
	update := s3CreateBody(fake)
	update["name"] = "Renamed S3"
	update["secret_key"] = ""
	update["read_only"] = true
	resp, raw = doJSONRequest(t, http.MethodPatch, server.URL+"/v1/web/s3/"+id, update, map[string]string{webCSRFHeader: "1"})
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("update status=%d body=%s", resp.StatusCode, raw)
	}
	if value["library"].(map[string]any)["name"] != "Renamed S3" || value["library"].(map[string]any)["read_only"] != true {
		t.Fatalf("updated library=%+v", value)
	}
	if strings.Contains(string(raw), "s3-secret-pass") || !strings.Contains(mustRead(t, configPath), "s3-secret-pass") {
		t.Fatal("empty edit secret should preserve the stored secret and never echo it")
	}

	// WebDAV and S3 connections coexist in the same managed file.
	davServer, _ := newDAVServer(t)
	defer davServer.Close()
	davBody := map[string]any{
		"name": "My DAV", "url": davServer.URL + "/dav", "username": "dav-user",
		"password": "dav-pass", "timeout_seconds": 10,
	}
	resp, raw = doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/webdav", davBody, map[string]string{webCSRFHeader: "1"})
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("create webdav status=%d body=%s", resp.StatusCode, raw)
	}
	_ = json.Unmarshal(raw, &value)
	davID := value["library"].(map[string]any)["id"].(string)
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/webdav", nil, nil)
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK || len(value["libraries"].([]any)) != 1 {
		t.Fatalf("webdav list after creating both=%s", raw)
	}
	// Editing a WebDAV connection must preserve the S3 entry as well.
	davBody["name"] = "Renamed DAV"
	resp, raw = doJSONRequest(t, http.MethodPatch, server.URL+"/v1/web/webdav/"+davID, davBody, map[string]string{webCSRFHeader: "1"})
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("update webdav status=%d body=%s", resp.StatusCode, raw)
	}
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/s3", nil, nil)
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK || len(value["libraries"].([]any)) != 1 {
		t.Fatalf("S3 connection lost after WebDAV update: %s", raw)
	}

	// Deleting S3 keeps the WebDAV connection and does not touch bucket data.
	fake.put("linksave/keep.txt", []byte("keep"))
	resp, raw = doJSONRequest(t, http.MethodDelete, server.URL+"/v1/web/s3/"+id, nil, map[string]string{webCSRFHeader: "1"})
	if resp.StatusCode != http.StatusNoContent {
		t.Fatalf("delete status=%d body=%s", resp.StatusCode, raw)
	}
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/s3", nil, nil)
	_ = json.Unmarshal(raw, &value)
	if len(value["libraries"].([]any)) != 0 {
		t.Fatalf("S3 libraries after delete=%s", raw)
	}
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/webdav", nil, nil)
	_ = json.Unmarshal(raw, &value)
	if len(value["libraries"].([]any)) != 1 || value["libraries"].([]any)[0].(map[string]any)["id"] != davID {
		t.Fatalf("webdav connection lost after S3 delete: %s", raw)
	}
	if string(fake.get("linksave/keep.txt")) != "keep" {
		t.Fatal("deleting an S3 connection must not delete bucket data")
	}
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", nil, nil)
	_ = json.Unmarshal(raw, &value)
	if len(value["libraries"].([]any)) != 2 {
		t.Fatalf("libraries after deleting S3=%s", raw)
	}
}

func TestS3AdminValidationAndCSRF(t *testing.T) {
	base := t.TempDir()
	adminStore, err := storage.New(filepath.Join(base, "admin"), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	handler := New(Config{Store: adminStore, LibrariesPath: filepath.Join(base, "libraries.json")})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()
	fake := newFakeS3(t)

	// Missing CSRF header is rejected.
	resp, _ := doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3", s3CreateBody(fake), nil)
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("missing csrf status=%d", resp.StatusCode)
	}
	// Missing secret / bucket / invalid path style are 400.
	for name, mutate := range map[string]func(map[string]any){
		"missing secret":     func(body map[string]any) { delete(body, "secret_key") },
		"missing bucket":     func(body map[string]any) { delete(body, "bucket") },
		"missing region":     func(body map[string]any) { delete(body, "region") },
		"missing endpoint":   func(body map[string]any) { delete(body, "endpoint") },
		"invalid path style": func(body map[string]any) { body["path_style"] = "bogus" },
		"endpoint with path": func(body map[string]any) { body["endpoint"] = fake.url() + "/prefix" },
	} {
		body := s3CreateBody(fake)
		mutate(body)
		resp, raw := doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3", body, map[string]string{webCSRFHeader: "1"})
		if resp.StatusCode != http.StatusBadRequest {
			t.Fatalf("%s: status=%d body=%s", name, resp.StatusCode, raw)
		}
	}
	// A valid second entry with a colliding explicit id is a conflict.
	body := s3CreateBody(fake)
	body["id"] = "s3"
	resp, raw := doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3", body, map[string]string{webCSRFHeader: "1"})
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("create status=%d body=%s", resp.StatusCode, raw)
	}
	resp, _ = doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3", body, map[string]string{webCSRFHeader: "1"})
	if resp.StatusCode != http.StatusConflict {
		t.Fatalf("duplicate id status=%d", resp.StatusCode)
	}
}

func seedFakeS3Game(f *fakeS3) {
	prefix := "linksave/"
	f.put(prefix+"layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`))
	sha := testSHA
	sav := []byte("old-sram")
	savHash := sha256.Sum256(sav)
	savMeta := map[string]any{
		"schema": 2, "kind": "sav",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": sha, "game": "合金弹头"},
		"version": 2, "device_id": "dev", "updated_at": "2026-12-09T10:00:00Z",
		"files":          map[string]any{"合金弹头.sav": map[string]any{"sha256": hex.EncodeToString(savHash[:]), "size": len(sav)}},
		"aggregate_hash": aggregateHash(map[string]metaFile{"合金弹头.sav": {SHA256: hex.EncodeToString(savHash[:]), Size: int64(len(sav))}}),
	}
	raw, _ := json.Marshal(savMeta)
	f.put(prefix+"GBA/"+sha+"/sav/meta.json", raw)
	f.put(prefix+"GBA/"+sha+"/sav/合金弹头.sav", sav)
	f.put(prefix+"GBA/"+sha+"/sav/", nil)

	state := []byte("old-state")
	stateHash := sha256.Sum256(state)
	stateMeta := map[string]any{
		"schema": 2, "kind": "state", "core": "mgba",
		"unit":    map[string]any{"platform": "GBA", "rom_sha256": sha, "game": "合金弹头"},
		"version": 2, "device_id": "dev", "updated_at": "2026-12-09T10:00:00Z",
		"files":          map[string]any{"resume.state": map[string]any{"sha256": hex.EncodeToString(stateHash[:]), "size": len(state)}},
		"aggregate_hash": aggregateHash(map[string]metaFile{"resume.state": {SHA256: hex.EncodeToString(stateHash[:]), Size: int64(len(state))}}),
	}
	raw, _ = json.Marshal(stateMeta)
	f.put(prefix+"GBA/"+sha+"/state/mgba/meta.json", raw)
	f.put(prefix+"GBA/"+sha+"/state/mgba/resume.state", state)
}

func TestS3LibraryBrowseUploadTrashThroughWebAPI(t *testing.T) {
	base := t.TempDir()
	adminStore, err := storage.New(filepath.Join(base, "admin"), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	configPath := filepath.Join(base, "libraries.json")
	handler := New(Config{Store: adminStore, LibrariesPath: configPath})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()
	fake := newFakeS3(t)
	seedFakeS3Game(fake)

	body := s3CreateBody(fake)
	body["id"] = "s3"
	body["index"] = "off"
	resp, raw := doJSONRequest(t, http.MethodPost, server.URL+"/v1/web/s3", body, map[string]string{webCSRFHeader: "1"})
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("create S3 library status=%d body=%s", resp.StatusCode, raw)
	}

	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/libraries/s3/games", nil, nil)
	var value map[string]any
	_ = json.Unmarshal(raw, &value)
	games, _ := value["games"].([]any)
	if resp.StatusCode != http.StatusOK || len(games) != 1 || games[0].(map[string]any)["game"] != "合金弹头" {
		t.Fatalf("games status=%d body=%s", resp.StatusCode, raw)
	}

	// Replace the battery save through the generic web upload path.
	savQuery := url.Values{"platform": {"GBA"}, "sha": {testSHA}}.Encode()
	req, err := http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/s3/sav?"+savQuery, strings.NewReader("new-sram"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	raw, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK || value["version"] != float64(3) {
		t.Fatalf("sav upload status=%d body=%s", resp.StatusCode, raw)
	}
	if got := string(fake.get("linksave/GBA/" + testSHA + "/sav/合金弹头.sav")); got != "new-sram" {
		t.Fatalf("S3 sav after upload=%q", got)
	}

	// Replace the save state.
	stateQuery := url.Values{"platform": {"GBA"}, "sha": {testSHA}, "scope": {"mgba"}}.Encode()
	req, err = http.NewRequest(http.MethodPost, server.URL+"/v1/web/libraries/s3/state?"+stateQuery, strings.NewReader("new-state"))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	raw, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	value = map[string]any{}
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK || value["version"] != float64(3) {
		t.Fatalf("state upload status=%d body=%s", resp.StatusCode, raw)
	}

	// Delete the sav unit: it moves to the application-level trash prefix.
	unitQuery := url.Values{"platform": {"GBA"}, "sha": {testSHA}, "unit": {"sav"}}.Encode()
	req, err = http.NewRequest(http.MethodDelete, server.URL+"/v1/web/libraries/s3/unit?"+unitQuery, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(webCSRFHeader, "1")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	raw, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	value = map[string]any{}
	_ = json.Unmarshal(raw, &value)
	if resp.StatusCode != http.StatusOK || value["trashed"] == "" {
		t.Fatalf("unit delete status=%d body=%s", resp.StatusCode, raw)
	}
	resp, raw = doJSONRequest(t, http.MethodGet, server.URL+"/v1/web/libraries/s3/trash", nil, nil)
	value = map[string]any{}
	_ = json.Unmarshal(raw, &value)
	if entries, _ := value["entries"].([]any); len(entries) == 0 {
		t.Fatalf("trash empty after S3 delete: %s", raw)
	}
}

func TestS3LibraryIsAdminOnlyInMultiUserMode(t *testing.T) {
	base := t.TempDir()
	adminRoot := filepath.Join(base, "admin")
	usersRoot := filepath.Join(base, "users")
	aliceRoot := filepath.Join(usersRoot, "alice")
	adminStore := mustStore(t, adminRoot)
	_ = mustStore(t, aliceRoot)
	users, err := auth.Open(filepath.Join(base, "users.sqlite"))
	if err != nil {
		t.Fatal(err)
	}
	defer users.Close()
	if _, err := users.BootstrapAdmin("admin", "admin-pass", "local", adminRoot); err != nil {
		t.Fatal(err)
	}
	if _, err := users.CreateUser("alice", "Alice", "alice-pass", auth.RoleUser, "user-alice", aliceRoot); err != nil {
		t.Fatal(err)
	}
	fake := newFakeS3(t)
	backend, err := linkss3.New(linkss3.Config{
		Endpoint: fake.url(), Region: "us-east-1", Bucket: fakeS3Bucket, Prefix: "/linksave",
		AccessKey: "ak", SecretKey: "sk", PathStyle: "on", Timeout: 5 * time.Second, MaxBody: 1 << 20,
	})
	if err != nil {
		t.Fatal(err)
	}
	handler := New(Config{
		Store:         adminStore,
		Users:         users,
		UsersRoot:     usersRoot,
		LibrariesPath: filepath.Join(base, "libraries.json"),
		WebBackends: []WebBackendConfig{
			{ID: "s3", Name: "S3", Kind: "s3", Backend: backend},
		},
	})
	defer handler.Close()
	server := httptest.NewServer(handler)
	defer server.Close()
	adminCookie := loginCookie(t, server.URL, "admin", "admin-pass")
	aliceCookie := loginCookie(t, server.URL, "alice", "alice-pass")

	resp := sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", adminCookie, nil)
	raw, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || !strings.Contains(string(raw), `"id":"s3"`) {
		t.Fatalf("admin libraries status=%d body=%s", resp.StatusCode, raw)
	}
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries", aliceCookie, nil)
	raw, _ = io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK || strings.Contains(string(raw), `"id":"s3"`) || !strings.Contains(string(raw), `"id":"user-alice"`) {
		t.Fatalf("alice libraries status=%d body=%s", resp.StatusCode, raw)
	}
	// A normal user cannot discover or access the S3 library through scoped routes.
	for _, path := range []string{"/v1/web/libraries/s3/games", "/v1/web/libraries/s3/overview", "/v1/web/libraries/s3/trash"} {
		resp = sessionRequest(t, http.MethodGet, server.URL+path, aliceCookie, nil)
		resp.Body.Close()
		if resp.StatusCode != http.StatusNotFound {
			t.Fatalf("alice %s status=%d", path, resp.StatusCode)
		}
	}
	// Admin sees games through the S3 backend.
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/libraries/s3/games", adminCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("admin S3 games status=%d", resp.StatusCode)
	}
	// S3 connection management endpoints are admin-only.
	resp = sessionRequest(t, http.MethodGet, server.URL+"/v1/web/s3", aliceCookie, nil)
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("alice list S3 status=%d", resp.StatusCode)
	}
	req, _ := http.NewRequest(http.MethodPost, server.URL+"/v1/web/s3", strings.NewReader(`{}`))
	req.AddCookie(aliceCookie)
	req.Header.Set(webCSRFHeader, "1")
	req.Header.Set("Content-Type", "application/json")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("alice create S3 status=%d", resp.StatusCode)
	}
}
