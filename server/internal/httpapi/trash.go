package httpapi

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"net/http"
	"path"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
)

const trashRoot = ".linksave-trash"

type trashRecord struct {
	Original  string `json:"original"`
	DeletedAt string `json:"deleted_at"`
}

func newTrashBase() string {
	suffix := make([]byte, 4)
	if _, err := rand.Read(suffix); err != nil {
		for i := range suffix {
			suffix[i] = byte(time.Now().UnixNano() >> (i * 8))
		}
	}
	stamp := time.Now().UTC().Format("20060102T150405Z") + "-" + hex.EncodeToString(suffix)
	return path.Join(trashRoot, stamp)
}

func (s *Server) moveToTrash(backend *webBackendState, rel string) (string, *storage.Error) {
	base := newTrashBase()
	destination := path.Join(base, rel)
	if _, err := backend.cfg.Backend.Mkdir(path.Dir(destination)); err != nil {
		return "", err
	}
	moved, err := backend.cfg.Backend.MoveTree(rel, destination, false)
	if err != nil {
		return "", err
	}
	if !moved {
		return "", &storage.Error{Status: 404, Code: "not_found", Message: "object not found"}
	}
	record, marshalErr := json.Marshal(trashRecord{
		Original:  rel,
		DeletedAt: time.Now().UTC().Format(time.RFC3339),
	})
	if marshalErr == nil {
		// The sidecar is best-effort: the original path is also recoverable
		// from the trash tree when this write fails.
		_, _ = backend.cfg.Backend.Put(path.Join(base, "trash.json"), record)
	}
	return destination, nil
}

func (s *Server) handleWebTrash(w http.ResponseWriter, r *http.Request) {
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		s.handleWebTrashList(w, r, backend)
	case http.MethodDelete:
		s.handleWebTrashDelete(w, r, backend)
	default:
		methodNotAllowed(w, "GET, HEAD, DELETE")
	}
}

func (s *Server) handleWebTrashList(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	entries, err := backend.cfg.Backend.List(trashRoot)
	if err != nil {
		if err.Status == http.StatusNotFound {
			writeJSON(w, http.StatusOK, map[string]any{
				"ok":      true,
				"backend": backend.cfg.ID,
				"entries": []any{},
			})
			return
		}
		writeStoreError(w, err)
		return
	}
	out := make([]map[string]any, 0, len(entries))
	for _, entry := range entries {
		if !entry.IsDir {
			continue
		}
		id := entry.Name
		record := trashRecord{}
		if raw, getErr := backend.cfg.Backend.Get(path.Join(trashRoot, id, "trash.json")); getErr == nil {
			_ = json.Unmarshal(raw, &record)
		}
		out = append(out, map[string]any{
			"id":         id,
			"path":       path.Join(trashRoot, id),
			"original":   record.Original,
			"deleted_at": record.DeletedAt,
			"modified":   entry.Modified,
		})
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"backend": backend.cfg.ID,
		"entries": out,
	})
}

func (s *Server) handleWebTrashDelete(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden",
			"missing "+webCSRFHeader+": 1 header")
		return
	}
	if backend.cfg.ReadOnly {
		writeError(w, http.StatusForbidden, "read_only", "backend is read-only")
		return
	}
	id := strings.TrimSpace(r.URL.Query().Get("name"))
	if id == "" || id == "." || id == ".." || strings.ContainsAny(id, `/\`) || strings.ContainsAny(id, "\x00\r\n") {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid trash entry")
		return
	}
	removed, err := backend.cfg.Backend.RemoveTree(path.Join(trashRoot, id))
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if !removed {
		writeError(w, http.StatusNotFound, "not_found", "trash entry not found")
		return
	}
	s.markBackendIndexDirty(backend)
	if s.logger != nil {
		s.logger.Printf("web: purged trash %s backend=%s remote=%s", id, backend.cfg.ID, r.RemoteAddr)
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"backend": backend.cfg.ID,
		"purged":  id,
	})
}
