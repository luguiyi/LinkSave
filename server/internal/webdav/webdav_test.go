package webdav

import (
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

const testSHA = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"

func newTestServer(t *testing.T) (*httptest.Server, *Backend) {
	t.Helper()
	mux := http.NewServeMux()
	mux.HandleFunc("/dav/", func(w http.ResponseWriter, r *http.Request) {
		if user, pass, ok := r.BasicAuth(); !ok || user != "u" || pass != "p" {
			w.Header().Set("WWW-Authenticate", `Basic realm="dav"`)
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		switch {
		case r.Method == "PROPFIND" && r.URL.Path == "/dav/":
			listResponse(w, r.URL.Path, []string{"GBA/", "layout.json"})
		case r.Method == "PROPFIND" && r.URL.Path == "/dav/GBA/":
			listResponse(w, r.URL.Path, []string{"GBA/" + testSHA + "/"})
		case r.Method == http.MethodGet && r.URL.Path == "/dav/GBA/"+testSHA+"/state/meta.json":
			w.Header().Set("Content-Type", "application/json")
			_, _ = io.WriteString(w, `{"schema":2,"kind":"state"}`)
		case r.Method == "MKCOL" && r.URL.Path == "/dav/newdir/":
			w.WriteHeader(http.StatusCreated)
		case r.Method == http.MethodPut && r.URL.Path == "/dav/GBA/new.sav":
			data, _ := io.ReadAll(r.Body)
			if string(data) != "new-content" {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			w.WriteHeader(http.StatusCreated)
		case r.Method == "MOVE" && r.URL.Path == "/dav/GBA/new.sav":
			if !strings.HasSuffix(r.Header.Get("Destination"), "/dav/archive/new.sav") {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			w.WriteHeader(http.StatusCreated)
		case r.Method == http.MethodDelete && strings.HasPrefix(r.URL.Path, "/dav/GBA/"):
			w.WriteHeader(http.StatusNoContent)
		default:
			http.NotFound(w, r)
		}
	})
	server := httptest.NewServer(mux)
	t.Cleanup(server.Close)
	backend, err := New(Config{
		URL:      server.URL + "/dav",
		Username: "u",
		Password: "p",
		Timeout:  5 * time.Second,
		MaxBody:  1 << 20,
	})
	if err != nil {
		t.Fatal(err)
	}
	return server, backend
}

func listResponse(w http.ResponseWriter, requestPath string, names []string) {
	w.Header().Set("Content-Type", "application/xml; charset=utf-8")
	w.WriteHeader(http.StatusMultiStatus)
	_, _ = fmt.Fprintf(w, `<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">`)
	_, _ = fmt.Fprintf(w, `<d:response><d:href>%s</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`, requestPath)
	for _, name := range names {
		href := requestPath + name
		if strings.HasSuffix(name, "/") {
			_, _ = fmt.Fprintf(w, `<d:response><d:href>%s</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`, href)
			continue
		}
		_, _ = fmt.Fprintf(w, `<d:response><d:href>%s</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>5</d:getcontentlength><d:getlastmodified>Tue, 09 Dec 2026 10:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`, href)
	}
	_, _ = fmt.Fprint(w, `</d:multistatus>`)
}

func TestListParsesEntriesAndHidesSelf(t *testing.T) {
	_, backend := newTestServer(t)
	entries, err := backend.List("")
	if err != nil {
		t.Fatalf("list: %v", err)
	}
	if len(entries) != 2 {
		t.Fatalf("entries=%+v", entries)
	}
	byName := map[string]bool{}
	for _, entry := range entries {
		byName[entry.Name] = entry.IsDir
	}
	if !byName["GBA"] {
		t.Fatalf("GBA missing or not dir: %+v", entries)
	}
	if isDir, ok := byName["layout.json"]; !ok || isDir {
		t.Fatalf("layout.json missing or dir: %+v", entries)
	}
	for _, entry := range entries {
		if entry.Name == "layout.json" {
			if entry.Size != 5 || entry.Modified != "2026-12-09T10:00:00Z" {
				t.Fatalf("file entry=%+v", entry)
			}
		}
	}

	children, err := backend.List("GBA")
	if err != nil {
		t.Fatalf("list GBA: %v", err)
	}
	if len(children) != 1 || children[0].Name != testSHA || !children[0].IsDir {
		t.Fatalf("children=%+v", children)
	}
}

func TestGetAndErrors(t *testing.T) {
	_, backend := newTestServer(t)
	data, err := backend.Get("GBA/" + testSHA + "/state/meta.json")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if !strings.Contains(string(data), `"kind":"state"`) {
		t.Fatalf("data=%q", data)
	}
	if _, err := backend.Get("missing"); err == nil || err.Status != 404 {
		t.Fatalf("missing error=%+v", err)
	}
	if _, err := backend.Get("../etc/passwd"); err == nil || err.Status != 400 {
		t.Fatalf("traversal error=%+v", err)
	}
}

func TestAuthFailure(t *testing.T) {
	server, _ := newTestServer(t)
	backend, err := New(Config{URL: server.URL + "/dav", Username: "u", Password: "wrong"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := backend.List(""); err == nil || err.Status != 403 || err.Code != "auth" {
		t.Fatalf("auth error=%+v", err)
	}
}

func TestDeleteAndMkdirPutMove(t *testing.T) {
	server, backend := newTestServer(t)
	removed, err := backend.RemoveTree("GBA/" + testSHA + "/state")
	if err != nil || !removed {
		t.Fatalf("remove=%v err=%+v", removed, err)
	}
	removed, err = backend.RemoveTree("missing")
	if err != nil || removed {
		t.Fatalf("missing remove=%v err=%+v", removed, err)
	}
	created, err := backend.Mkdir("newdir")
	if err != nil || !created {
		t.Fatalf("mkdir=%v err=%+v", created, err)
	}
	put, err := backend.Put("GBA/new.sav", []byte("new-content"))
	if err != nil || !put {
		t.Fatalf("put=%v err=%+v", put, err)
	}
	moved, err := backend.MoveTree("GBA/new.sav", "archive/new.sav", false)
	if err != nil || !moved {
		t.Fatalf("move=%v err=%+v", moved, err)
	}
	_ = server
}
