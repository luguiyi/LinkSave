package httpapi

import (
	"encoding/json"
	"net/http"
	"path"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
)

const conflictMarker = ".conflict."
const conflictManifestName = ".linksave-conflict.json"

type conflictFileRecord struct {
	SHA256 string `json:"sha256,omitempty"`
	Size   int64  `json:"size,omitempty"`
	Status string `json:"status,omitempty"`
}

type conflictManifest struct {
	Schema          int                           `json:"schema"`
	Kind            string                        `json:"kind,omitempty"`
	UnitVersion     uint64                        `json:"unit_version,omitempty"`
	DeviceID        string                        `json:"device_id,omitempty"`
	CreatedAt       string                        `json:"created_at,omitempty"`
	Complete        bool                          `json:"complete"`
	IncompleteFiles []string                      `json:"incomplete_files,omitempty"`
	Files           map[string]conflictFileRecord `json:"files,omitempty"`
}

type conflictRestoreRequest struct {
	Platform               string `json:"platform"`
	SHA                    string `json:"sha"`
	Unit                   string `json:"unit"`
	Scope                  string `json:"scope,omitempty"`
	BackupName             string `json:"backup_name"`
	ExpectedTargetRevision string `json:"expected_target_revision"`
}

func validConflictBackupName(name string) bool {
	return strings.HasPrefix(name, conflictMarker) && validSnapshotID(name)
}

func readConflictManifest(backend *webBackendState, backupPath string) (conflictManifest, *storage.Error) {
	var manifest conflictManifest
	raw, err := backend.cfg.Backend.Get(path.Join(backupPath, conflictManifestName))
	if err != nil {
		return manifest, err
	}
	if jsonErr := json.Unmarshal(raw, &manifest); jsonErr != nil {
		return manifest, integrityError("conflict backup manifest is invalid: %v", jsonErr)
	}
	return manifest, nil
}

// handleWebConflicts lists hidden client conflict backups kept inside active
// units and verifies both their manifest and the stored old unit bytes.
func (s *Server) handleWebConflicts(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	entries := make([]map[string]any, 0)
	for gi := range games {
		game := &games[gi]
		for ui := range game.Units {
			unit := &game.Units[ui]
			children, listErr := backend.cfg.Backend.List(unit.Path)
			if listErr != nil {
				continue
			}
			for _, child := range children {
				if !child.IsDir || !validConflictBackupName(child.Name) {
					continue
				}
				backupPath := path.Join(unit.Path, child.Name)
				manifest, manifestErr := readConflictManifest(backend, backupPath)
				recoverable := false
				verification := ""
				if manifestErr != nil {
					verification = manifestErr.Message
				} else if !manifest.Complete {
					verification = "manifest marks backup incomplete"
				} else if _, verifyErr := readVerifiedUnit(backend.cfg.Backend, backupPath); verifyErr != nil {
					verification = verifyErr.Message
				} else {
					recoverable = true
				}
				entries = append(entries, map[string]any{
					"game_name":        game.Game,
					"platform":         game.Platform,
					"rom_sha256":       game.RomSHA256,
					"unit":             unit.Kind,
					"scope":            unit.Scope,
					"backup_name":      child.Name,
					"backup_path":      backupPath,
					"complete":         manifest.Complete,
					"recoverable":      recoverable,
					"unit_version":     manifest.UnitVersion,
					"device_id":        manifest.DeviceID,
					"created_at":       manifest.CreatedAt,
					"incomplete_files": manifest.IncompleteFiles,
					"files":            manifest.Files,
					"verification":     verification,
				})
			}
		}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "entries": entries,
	})
}

// handleWebConflictRestore publishes a complete verified conflict backup as a
// new current version, keeping the pre-restore current version in history/trash.
func (s *Server) handleWebConflictRestore(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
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
	var form conflictRestoreRequest
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	if strings.TrimSpace(form.Platform) == "" || strings.TrimSpace(form.SHA) == "" ||
		strings.TrimSpace(form.Unit) == "" || !validConflictBackupName(form.BackupName) ||
		strings.TrimSpace(form.ExpectedTargetRevision) == "" {
		writeError(w, http.StatusBadRequest, "bad_request", "platform, sha, unit, backup_name and expected_target_revision are required")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	game, unit := findHistoryUnit(games, form.Platform, form.SHA, form.Unit, form.Scope)
	if game == nil || unit == nil {
		writeError(w, http.StatusNotFound, "not_found", "unit not found")
		return
	}
	if unitRevision(*unit) != form.ExpectedTargetRevision {
		writeError(w, http.StatusConflict, "stale_confirmation", "the target unit changed before restore; refresh conflicts and confirm again")
		return
	}
	backupPath := path.Join(unit.Path, form.BackupName)
	manifest, manifestErr := readConflictManifest(backend, backupPath)
	if manifestErr != nil {
		writeStoreError(w, manifestErr)
		return
	}
	if !manifest.Complete {
		writeError(w, http.StatusConflict, "conflict_backup_incomplete", "conflict backup is marked incomplete and cannot be restored")
		return
	}
	backup, verifyErr := readVerifiedUnit(backend.cfg.Backend, backupPath)
	if verifyErr != nil {
		writeStoreError(w, verifyErr)
		return
	}
	if backup.doc.Kind != "" && backup.doc.Kind != unit.Kind {
		writeError(w, http.StatusConflict, "incompatible_unit", "conflict backup kind does not match the target unit")
		return
	}
	if backup.doc.Unit.Platform != "" && !strings.EqualFold(backup.doc.Unit.Platform, game.Platform) {
		writeError(w, http.StatusConflict, "incompatible_unit", "conflict backup platform does not match the target game")
		return
	}
	if backup.doc.Unit.RomSHA256 != "" && !strings.EqualFold(backup.doc.Unit.RomSHA256, game.RomSHA256) {
		writeError(w, http.StatusConflict, "incompatible_unit", "conflict backup ROM hash does not match the target game")
		return
	}
	hiddenDirs := []string{}
	if children, listErr := backend.cfg.Backend.List(unit.Path); listErr == nil {
		for _, child := range children {
			if child.IsDir && strings.HasPrefix(child.Name, conflictMarker) {
				hiddenDirs = append(hiddenDirs, child.Name)
			}
		}
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(backup.metaRaw, &fields); err != nil {
		writeStoreError(w, integrityError("conflict backup meta.json is invalid: %v", err))
		return
	}
	nextVersion := unit.Version + 1
	fields["version"], _ = json.Marshal(nextVersion)
	fields["previous_version"], _ = json.Marshal(unit.Version)
	fields["device_id"], _ = json.Marshal("web-conflict-restore")
	fields["updated_at"], _ = json.Marshal(time.Now().UTC().Format(time.RFC3339))
	fields["restored_from_conflict"] = json.RawMessage(mustJSON(map[string]any{
		"backup_name": form.BackupName, "backup_path": backupPath,
	}))
	newMeta, marshalErr := json.Marshal(fields)
	if marshalErr != nil {
		writeError(w, http.StatusInternalServerError, "io", marshalErr.Error())
		return
	}
	trashBackup, commitErr := stageAndCommitUnit(backend.cfg.Backend, unit.Path, backup.files, newMeta, true, "conflict_restore")
	if commitErr != nil {
		writeStoreError(w, commitErr)
		return
	}
	// stageAndCommit moves the old unit (which contains the hidden conflict
	// backups) to trash. Move those backups back into the new active unit so
	// they remain discoverable after a restore.
	if trashBackup != "" {
		for _, name := range hiddenDirs {
			if _, err := backend.cfg.Backend.MoveTree(path.Join(trashBackup, name), path.Join(unit.Path, name), false); err != nil {
				if s.logger != nil {
					s.logger.Printf("web: preserve conflict backup %s after restore failed: %s", name, err.Message)
				}
			}
		}
	}
	s.markBackendIndexDirty(backend)
	s.recordAuditEvent(backend, map[string]any{
		"action": "restore_conflict_as_new_version", "unit_path": unit.Path,
		"backup_name": form.BackupName, "previous_version": unit.Version,
		"new_version": nextVersion, "actor": "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "action": "restored", "version": nextVersion,
		"previous_version": unit.Version, "backup_name": form.BackupName, "trashed": trashBackup,
	})
}

func mustJSON(value any) []byte {
	raw, _ := json.Marshal(value)
	return raw
}
