package httpapi

import (
	"archive/zip"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"path"
	"sort"
	"strings"

	"github.com/luguiyi/linksave-server/internal/storage"
)

const maxImportArchiveBytes = int64(1 << 30)

func skipBackupPath(rel string) bool {
	if rel == ".linksave-trash" || strings.HasPrefix(rel, ".linksave-trash/") {
		return true
	}
	for _, transient := range []string{
		txRoot, objectPendingRoot, objectTempRoot, auditRoot,
	} {
		if rel == transient || strings.HasPrefix(rel, transient+"/") {
			return true
		}
	}
	return false
}

func collectBackupPaths(backend *webBackendState, rel string, out *[]string) *storage.Error {
	entries, err := backend.cfg.Backend.List(rel)
	if err != nil {
		if err.Status == http.StatusNotFound {
			return nil
		}
		return err
	}
	for _, entry := range entries {
		child := path.Join(rel, entry.Name)
		if skipBackupPath(child) {
			continue
		}
		if entry.IsDir {
			if err := collectBackupPaths(backend, child, out); err != nil {
				return err
			}
			continue
		}
		*out = append(*out, child)
	}
	return nil
}

func (s *Server) handleWebExport(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	files := make([]string, 0)
	if err := collectBackupPaths(backend, "", &files); err != nil {
		writeStoreError(w, err)
		return
	}
	sort.Strings(files)
	var buffer bytes.Buffer
	writer := zip.NewWriter(&buffer)
	written := 0
	for _, rel := range files {
		data, err := backend.cfg.Backend.Get(rel)
		if err != nil {
			_ = writer.Close()
			writeStoreError(w, err)
			return
		}
		entry, zipErr := writer.Create(rel)
		if zipErr != nil {
			_ = writer.Close()
			writeError(w, http.StatusInternalServerError, "io", zipErr.Error())
			return
		}
		if _, writeErr := entry.Write(data); writeErr != nil {
			_ = writer.Close()
			writeError(w, http.StatusInternalServerError, "io", writeErr.Error())
			return
		}
		written++
	}
	if err := writer.Close(); err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	s.recordAuditEvent(backend, map[string]any{
		"action": "export_library", "files": written, "bytes": buffer.Len(), "actor": "web",
	})
	filename := fmt.Sprintf("linksave-library-%s.zip", backend.cfg.ID)
	w.Header().Set("Content-Type", "application/zip")
	w.Header().Set("Content-Disposition", fmt.Sprintf("attachment; filename=%q", filename))
	w.Header().Set("Content-Length", fmt.Sprintf("%d", buffer.Len()))
	w.Header().Set("Cache-Control", "private, no-store")
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		_, _ = w.Write(buffer.Bytes())
	}
}

func (s *Server) rollbackImportedFiles(backend *webBackendState, written []string) {
	for i := len(written) - 1; i >= 0; i-- {
		_, _ = backend.cfg.Backend.RemoveTree(written[i])
	}
	s.markBackendIndexDirty(backend)
}

// handleWebImport imports an exported archive into an empty library. Existing
// games are never overwritten; every active unit is byte-verified before the
// import is accepted, and a failed verification removes the written files.
func (s *Server) handleWebImport(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
		return
	}
	if backend.cfg.ReadOnly {
		writeError(w, http.StatusForbidden, "read_only", "backend is read-only")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	entries, listErr := backend.cfg.Backend.List("")
	if listErr == nil {
		for _, entry := range entries {
			if entry.Name == "layout.json" || entry.Name == ".linksave-server" {
				continue
			}
			writeError(w, http.StatusConflict, "conflict", "target library is not empty; import only into an empty library")
			return
		}
	} else if listErr.Status != http.StatusNotFound {
		writeStoreError(w, listErr)
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, maxImportArchiveBytes)
	body, readErr := io.ReadAll(r.Body)
	if readErr != nil {
		writeError(w, http.StatusRequestEntityTooLarge, "body_too_large", "library archive exceeds the import limit")
		return
	}
	reader, zipErr := zip.NewReader(bytes.NewReader(body), int64(len(body)))
	if zipErr != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid library archive")
		return
	}
	if len(reader.File) > 20000 {
		writeError(w, http.StatusBadRequest, "bad_request", "library archive contains too many files")
		return
	}
	written := make([]string, 0, len(reader.File))
	seen := map[string]bool{}
	for _, file := range reader.File {
		if file.FileInfo().IsDir() {
			continue
		}
		rel := strings.TrimPrefix(file.Name, "/")
		if !safeRelativePath(rel) || skipBackupPath(rel) {
			s.rollbackImportedFiles(backend, written)
			writeError(w, http.StatusBadRequest, "bad_path", "archive contains an unsafe or disallowed path: "+file.Name)
			return
		}
		if seen[rel] {
			s.rollbackImportedFiles(backend, written)
			writeError(w, http.StatusBadRequest, "bad_request", "archive contains duplicate path: "+rel)
			return
		}
		seen[rel] = true
		if file.UncompressedSize64 > uint64(maxImportArchiveBytes) {
			s.rollbackImportedFiles(backend, written)
			writeError(w, http.StatusBadRequest, "bad_request", "archive entry is too large: "+rel)
			return
		}
		rc, openErr := file.Open()
		if openErr != nil {
			s.rollbackImportedFiles(backend, written)
			writeError(w, http.StatusBadRequest, "bad_request", "cannot read archive entry: "+rel)
			return
		}
		data, entryErr := io.ReadAll(io.LimitReader(rc, maxImportArchiveBytes+1))
		_ = rc.Close()
		if entryErr != nil || int64(len(data)) > maxImportArchiveBytes {
			s.rollbackImportedFiles(backend, written)
			writeError(w, http.StatusBadRequest, "bad_request", "archive entry is too large or unreadable: "+rel)
			return
		}
		if parent := path.Dir(rel); parent != "." && parent != "/" {
			if _, mkErr := backend.cfg.Backend.Mkdir(parent); mkErr != nil {
				s.rollbackImportedFiles(backend, written)
				writeStoreError(w, mkErr)
				return
			}
		}
		if _, putErr := backend.cfg.Backend.Put(rel, data); putErr != nil {
			s.rollbackImportedFiles(backend, written)
			writeStoreError(w, putErr)
			return
		}
		written = append(written, rel)
	}
	s.markBackendIndexDirty(backend)
	games, _, _, gamesErr := s.freshGames(backend)
	if gamesErr != nil {
		s.rollbackImportedFiles(backend, written)
		writeError(w, http.StatusInternalServerError, "io", gamesErr.Error())
		return
	}
	if len(games) == 0 {
		s.rollbackImportedFiles(backend, written)
		writeError(w, http.StatusBadRequest, "bad_request", "archive contains no valid game unit")
		return
	}
	units := 0
	for gi := range games {
		for ui := range games[gi].Units {
			unit := &games[gi].Units[ui]
			units++
			if unit.Error != "" {
				s.rollbackImportedFiles(backend, written)
				writeStoreError(w, integrityError("imported unit %s is invalid: %s", unit.Path, unit.Error))
				return
			}
			if _, verifyErr := readVerifiedUnit(backend.cfg.Backend, unit.Path); verifyErr != nil {
				s.rollbackImportedFiles(backend, written)
				writeStoreError(w, verifyErr)
				return
			}
		}
	}
	// Verify every imported history snapshot record and its complete payload.
	historyChecked := 0
	for _, rel := range written {
		if !strings.HasPrefix(rel, historyRoot+"/") || !strings.HasSuffix(rel, "/snapshot.json") {
			continue
		}
		historyChecked++
		raw, getErr := backend.cfg.Backend.Get(rel)
		if getErr != nil {
			s.rollbackImportedFiles(backend, written)
			writeStoreError(w, getErr)
			return
		}
		var record snapshotRecord
		if jsonErr := json.Unmarshal(raw, &record); jsonErr != nil {
			s.rollbackImportedFiles(backend, written)
			writeStoreError(w, integrityError("imported history record %s is invalid: %v", rel, jsonErr))
			return
		}
		snapshotUnitDir := path.Join(path.Dir(rel), "unit")
		verified, verifyErr := readVerifiedUnit(backend.cfg.Backend, snapshotUnitDir)
		if verifyErr != nil {
			s.rollbackImportedFiles(backend, written)
			writeStoreError(w, verifyErr)
			return
		}
		if record.MetaSHA256 != "" && sha256Hex(verified.metaRaw) != record.MetaSHA256 {
			s.rollbackImportedFiles(backend, written)
			writeStoreError(w, integrityError("imported history snapshot %s meta hash does not match its record", record.ID))
			return
		}
	}
	s.markBackendIndexDirty(backend)
	s.recordAuditEvent(backend, map[string]any{
		"action": "import_library", "files": len(written), "games": len(games), "units": units,
		"history_snapshots": historyChecked, "actor": "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "action": "imported",
		"files": len(written), "games": len(games), "units": units, "history_snapshots": historyChecked,
	})
}
