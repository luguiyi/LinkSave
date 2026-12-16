package httpapi

import (
	"archive/zip"
	"bytes"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"mime"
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

	GameName   string `json:"game_name,omitempty"`
	Platform   string `json:"platform,omitempty"`
	RomSHA256  string `json:"rom_sha256,omitempty"`
	Unit       string `json:"unit,omitempty"`
	Scope      string `json:"scope,omitempty"`
	Version    uint64 `json:"version,omitempty"`
	DeviceID   string `json:"device_id,omitempty"`
	FileCount  int    `json:"file_count,omitempty"`
	TotalBytes int64  `json:"total_bytes,omitempty"`
	Reason     string `json:"reason,omitempty"`
	Operator   string `json:"operator,omitempty"`
	MetaSHA256 string `json:"meta_sha256,omitempty"`
	Verified   bool   `json:"verified,omitempty"`

	Children []trashChildRecord `json:"children,omitempty"`
}

type trashChildRecord struct {
	Path       string `json:"path"`
	Kind       string `json:"kind,omitempty"`
	Scope      string `json:"scope,omitempty"`
	Version    uint64 `json:"version,omitempty"`
	DeviceID   string `json:"device_id,omitempty"`
	MetaSHA256 string `json:"meta_sha256,omitempty"`
	FileCount  int    `json:"file_count,omitempty"`
	TotalBytes int64  `json:"total_bytes,omitempty"`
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
	return s.moveToTrashWithRecord(backend, rel, trashRecord{Original: rel})
}

func (s *Server) moveToTrashWithRecord(backend *webBackendState, rel string, record trashRecord) (string, *storage.Error) {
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
	record.Original = rel
	record.DeletedAt = time.Now().UTC().Format(time.RFC3339)
	encoded, marshalErr := json.Marshal(record)
	if marshalErr == nil {
		// The sidecar is best-effort: the original path is also recoverable
		// from the trash tree when this write fails.
		_, _ = backend.cfg.Backend.Put(path.Join(base, "trash.json"), encoded)
	}
	return destination, nil
}

func validTrashName(id string) bool {
	return id != "" && id != "." && id != ".." &&
		!strings.ContainsAny(id, `/\`) && !strings.ContainsAny(id, "\x00\r\n")
}

type trashDownloadFile struct {
	name string
	data []byte
}

func (s *Server) handleWebTrashDownload(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	id := strings.TrimSpace(r.URL.Query().Get("name"))
	if !validTrashName(id) {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid trash entry")
		return
	}
	rootPath := path.Join(trashRoot, id)
	files := make([]trashDownloadFile, 0, 8)
	var total int64
	const maxDownload = 256 << 20
	var walk func(string) *storage.Error
	walk = func(rel string) *storage.Error {
		entries, err := backend.cfg.Backend.List(rel)
		if err != nil {
			return err
		}
		for _, entry := range entries {
			child := path.Join(rel, entry.Name)
			if entry.IsDir {
				if walkErr := walk(child); walkErr != nil {
					return walkErr
				}
				continue
			}
			data, getErr := backend.cfg.Backend.Get(child)
			if getErr != nil {
				return getErr
			}
			if int64(len(data)) > maxDownload-total {
				return &storage.Error{Status: 413, Code: "body_too_large", Message: "trash entry is too large to download"}
			}
			total += int64(len(data))
			name := strings.TrimPrefix(strings.TrimPrefix(child, rootPath), "/")
			if name == "" || strings.Contains(name, "..") {
				continue
			}
			files = append(files, trashDownloadFile{name: name, data: data})
		}
		return nil
	}
	if err := walk(rootPath); err != nil {
		writeStoreError(w, err)
		return
	}
	var buffer bytes.Buffer
	zipWriter := zip.NewWriter(&buffer)
	for _, file := range files {
		entry, err := zipWriter.Create(file.name)
		if err != nil {
			writeError(w, http.StatusInternalServerError, "io", err.Error())
			return
		}
		if _, err := entry.Write(file.data); err != nil {
			writeError(w, http.StatusInternalServerError, "io", err.Error())
			return
		}
	}
	if err := zipWriter.Close(); err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	filename := fmt.Sprintf("linksave-trash-%s.zip", id)
	disposition := mime.FormatMediaType("attachment", map[string]string{"filename": filename})
	if disposition == "" {
		disposition = "attachment"
	}
	w.Header().Set("Content-Type", "application/zip")
	w.Header().Set("Content-Disposition", disposition)
	w.Header().Set("Content-Length", fmt.Sprintf("%d", buffer.Len()))
	w.Header().Set("Cache-Control", "private, no-store")
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		_, _ = w.Write(buffer.Bytes())
	}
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
			"id":          id,
			"path":        path.Join(trashRoot, id),
			"original":    record.Original,
			"deleted_at":  record.DeletedAt,
			"modified":    entry.Modified,
			"game_name":   record.GameName,
			"platform":    record.Platform,
			"rom_sha256":  record.RomSHA256,
			"unit":        record.Unit,
			"scope":       record.Scope,
			"version":     record.Version,
			"device_id":   record.DeviceID,
			"file_count":  record.FileCount,
			"total_bytes": record.TotalBytes,
			"reason":      record.Reason,
			"operator":    record.Operator,
			"meta_sha256": record.MetaSHA256,
			"verified":    record.Verified,
			"children":    record.Children,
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
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	id := strings.TrimSpace(r.URL.Query().Get("name"))
	if !validTrashName(id) {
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
