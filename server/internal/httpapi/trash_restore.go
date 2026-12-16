package httpapi

import (
	"encoding/json"
	"net/http"
	"path"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
)

type trashRestoreRequest struct {
	Name                   string `json:"name"`
	ExpectedTargetRevision string `json:"expected_target_revision"`
}

func readTrashRecord(backend *webBackendState, id string) (trashRecord, *storage.Error) {
	var record trashRecord
	raw, err := backend.cfg.Backend.Get(path.Join(trashRoot, id, "trash.json"))
	if err != nil {
		return record, err
	}
	if jsonErr := json.Unmarshal(raw, &record); jsonErr != nil {
		return record, integrityError("trash record %s is invalid: %v", id, jsonErr)
	}
	return record, nil
}

func (s *Server) removeTrashEntry(backend *webBackendState, id string) {
	if _, err := backend.cfg.Backend.RemoveTree(path.Join(trashRoot, id)); err != nil {
		if s.logger != nil {
			s.logger.Printf("web: cleanup restored trash entry %s failed: %s", id, err.Message)
		}
	}
}

// handleWebTrashRestore restores a trash entry as a new version (or moves a
// completely deleted game back when its target path is absent). It verifies
// the stored unit bytes against their manifest before publishing anything.
func (s *Server) handleWebTrashRestore(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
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
	var form trashRestoreRequest
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	form.Name = strings.TrimSpace(form.Name)
	if !validTrashName(form.Name) {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid trash entry")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()

	record, recordErr := readTrashRecord(backend, form.Name)
	if recordErr != nil {
		if recordErr.Status == http.StatusNotFound {
			writeError(w, http.StatusNotFound, "not_found", "trash entry not found")
		} else {
			writeStoreError(w, recordErr)
		}
		return
	}
	if !safeRelativePath(record.Original) {
		writeError(w, http.StatusConflict, "unrestorable", "trash entry has no valid original path")
		return
	}
	backupPath := path.Join(trashRoot, form.Name, record.Original)

	// Whole-game entry: metadata records every unit under the deleted game.
	if len(record.Children) > 0 {
		games, _, _, err := s.freshGames(backend)
		if err != nil {
			writeError(w, http.StatusInternalServerError, "io", err.Error())
			return
		}
		for i := range games {
			if games[i].Platform == record.Platform && strings.EqualFold(games[i].RomSHA256, record.RomSHA256) {
				writeError(w, http.StatusConflict, "conflict", "game already exists; restore individual units instead")
				return
			}
		}
		for _, child := range record.Children {
			if !safeRelativePath(child.Path) {
				writeStoreError(w, integrityError("trash game record contains an invalid child path"))
				return
			}
			unit, verifyErr := readVerifiedUnit(backend.cfg.Backend, path.Join(backupPath, child.Path))
			if verifyErr != nil {
				writeStoreError(w, verifyErr)
				return
			}
			if child.MetaSHA256 != "" && sha256Hex(unit.metaRaw) != child.MetaSHA256 {
				writeStoreError(w, integrityError("trash game child %s meta hash does not match its record", child.Path))
				return
			}
		}
		if _, err := backend.cfg.Backend.Mkdir(path.Dir(record.Original)); err != nil {
			writeStoreError(w, err)
			return
		}
		moved, moveErr := backend.cfg.Backend.MoveTree(backupPath, record.Original, false)
		if moveErr != nil {
			writeStoreError(w, moveErr)
			return
		}
		if !moved {
			writeError(w, http.StatusNotFound, "not_found", "trash backup is missing")
			return
		}
		s.removeTrashEntry(backend, form.Name)
		s.markBackendIndexDirty(backend)
		s.recordAuditEvent(backend, map[string]any{
			"action": "restore_game_from_trash", "trash_id": form.Name,
			"original": record.Original, "actor": "web",
		})
		writeJSON(w, http.StatusOK, map[string]any{
			"ok": true, "backend": backend.cfg.ID, "action": "restored_game",
			"original": record.Original, "units": len(record.Children),
		})
		return
	}

	if record.Platform == "" || record.RomSHA256 == "" || record.Unit == "" {
		writeError(w, http.StatusConflict, "unrestorable", "legacy trash entry has no structured unit metadata")
		return
	}
	backup, verifyErr := readVerifiedUnit(backend.cfg.Backend, backupPath)
	if verifyErr != nil {
		writeStoreError(w, verifyErr)
		return
	}
	if record.MetaSHA256 != "" && sha256Hex(backup.metaRaw) != record.MetaSHA256 {
		writeStoreError(w, integrityError("trash unit meta hash does not match its record"))
		return
	}
	if backup.doc.Kind != record.Unit {
		writeError(w, http.StatusConflict, "incompatible_unit", "trash unit kind does not match its record")
		return
	}
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	_, targetUnit := findHistoryUnit(games, record.Platform, record.RomSHA256, record.Unit, record.Scope)
	actualRevision := ""
	if targetUnit != nil {
		actualRevision = unitRevision(*targetUnit)
	}
	if actualRevision != form.ExpectedTargetRevision {
		writeError(w, http.StatusConflict, "stale_confirmation", "the target unit changed before restore; refresh trash and confirm again")
		return
	}
	targetPath := record.Original
	if targetUnit != nil {
		targetPath = targetUnit.Path
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(backup.metaRaw, &fields); err != nil {
		writeStoreError(w, integrityError("trash meta.json is invalid: %v", err))
		return
	}
	nextVersion := backup.doc.Version
	if targetUnit != nil {
		nextVersion = targetUnit.Version + 1
		fields["previous_version"], _ = json.Marshal(targetUnit.Version)
	} else {
		delete(fields, "previous_version")
	}
	fields["version"], _ = json.Marshal(nextVersion)
	fields["device_id"], _ = json.Marshal("web-trash-restore")
	fields["updated_at"], _ = json.Marshal(time.Now().UTC().Format(time.RFC3339))
	fields["restored_from_trash"], _ = json.Marshal(map[string]any{
		"trash_id": form.Name, "original": record.Original, "deleted_at": record.DeletedAt,
	})
	newMeta, marshalErr := json.Marshal(fields)
	if marshalErr != nil {
		writeError(w, http.StatusInternalServerError, "io", marshalErr.Error())
		return
	}
	trashed, commitErr := stageAndCommitUnit(backend.cfg.Backend, targetPath, backup.files, newMeta, targetUnit != nil, "trash_restore")
	if commitErr != nil {
		writeStoreError(w, commitErr)
		return
	}
	s.removeTrashEntry(backend, form.Name)
	s.markBackendIndexDirty(backend)
	s.recordAuditEvent(backend, map[string]any{
		"action": "restore_unit_from_trash", "trash_id": form.Name,
		"original": record.Original, "new_version": nextVersion, "actor": "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "action": "restored",
		"version": nextVersion, "previous_version": record.Version,
		"original": record.Original, "trashed": trashed,
	})
}
