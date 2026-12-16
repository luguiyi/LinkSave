package httpapi

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
)

const auditRoot = ".linksave-server/audit"

type restoreRequest struct {
	Platform               string `json:"platform"`
	SHA                    string `json:"sha"`
	Unit                   string `json:"unit"`
	Scope                  string `json:"scope,omitempty"`
	SnapshotID             string `json:"snapshot_id"`
	ExpectedTargetRevision string `json:"expected_target_revision"`
}

func findHistoryUnit(games []catalog.Game, platform, sha, kind, scope string) (*catalog.Game, *catalog.Unit) {
	for i := range games {
		game := &games[i]
		if game.Platform != platform || !strings.EqualFold(game.RomSHA256, sha) {
			continue
		}
		for j := range game.Units {
			unit := &game.Units[j]
			if unit.Kind == kind && unit.Scope == scope {
				return game, unit
			}
		}
	}
	return nil, nil
}

func normalizeJSONField(raw json.RawMessage) []byte {
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 {
		return nil
	}
	var value any
	if json.Unmarshal(trimmed, &value) != nil {
		return trimmed
	}
	normalized, err := json.Marshal(value)
	if err != nil {
		return trimmed
	}
	return normalized
}

func snapshotCompatibility(rec snapshotRecord, currentMeta json.RawMessage) string {
	if len(bytes.TrimSpace(currentMeta)) == 0 {
		return "unknown"
	}
	var current map[string]json.RawMessage
	if json.Unmarshal(currentMeta, &current) != nil {
		return "unknown"
	}
	checks := []struct {
		old json.RawMessage
		key string
	}{
		{old: rec.Core, key: "core"},
		{old: rec.StateFormat, key: "state_format"},
	}
	for _, check := range checks {
		oldValue := normalizeJSONField(check.old)
		newValue := normalizeJSONField(current[check.key])
		if len(oldValue) == 0 && len(newValue) == 0 {
			continue
		}
		if len(oldValue) == 0 || len(newValue) == 0 {
			return "unknown"
		}
		if !bytes.Equal(oldValue, newValue) {
			return "incompatible"
		}
	}
	return "compatible"
}

func (s *Server) recordAuditEvent(backend *webBackendState, event map[string]any) {
	event["id"] = newTxID()
	event["created_at"] = time.Now().UTC().Format(time.RFC3339Nano)
	event["backend"] = backend.cfg.ID
	raw, err := json.Marshal(event)
	if err != nil {
		return
	}
	if _, mkErr := backend.cfg.Backend.Mkdir(auditRoot); mkErr != nil {
		if s.logger != nil {
			s.logger.Printf("web: audit mkdir failed backend=%s: %s", backend.cfg.ID, mkErr.Message)
		}
		return
	}
	if _, putErr := backend.cfg.Backend.Put(txAuditPath(event["id"].(string)), raw); putErr != nil && s.logger != nil {
		s.logger.Printf("web: audit write failed backend=%s: %s", backend.cfg.ID, putErr.Message)
	}
}

func txAuditPath(id string) string {
	return auditRoot + "/" + id + ".json"
}

// handleWebHistory lists verified historical snapshots for one active unit.
func (s *Server) handleWebHistory(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	query := r.URL.Query()
	platform := strings.TrimSpace(query.Get("platform"))
	sha := strings.TrimSpace(query.Get("sha"))
	kind := strings.TrimSpace(query.Get("unit"))
	scope := strings.TrimSpace(query.Get("scope"))
	if platform == "" || sha == "" || kind == "" {
		writeError(w, http.StatusBadRequest, "bad_request", "platform, sha and unit are required")
		return
	}
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	game, unit := findHistoryUnit(games, platform, sha, kind, scope)
	if game == nil || unit == nil {
		writeError(w, http.StatusNotFound, "not_found", "unit not found")
		return
	}
	records, listErr := listUnitSnapshots(backend.cfg.Backend, unit.Path)
	if listErr != nil {
		writeStoreError(w, listErr)
		return
	}
	snapshots := make([]map[string]any, 0, len(records))
	for _, rec := range records {
		raw, _ := json.Marshal(rec)
		var item map[string]any
		_ = json.Unmarshal(raw, &item)
		if item == nil {
			item = map[string]any{}
		}
		item["compatibility"] = snapshotCompatibility(rec, unit.Meta)
		snapshots = append(snapshots, item)
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":        true,
		"backend":   backend.cfg.ID,
		"platform":  game.Platform,
		"sha":       game.RomSHA256,
		"unit":      unit.Kind,
		"scope":     unit.Scope,
		"version":   unit.Version,
		"revision":  unitRevision(*unit),
		"snapshots": snapshots,
	})
}

// handleWebHistoryRestore publishes a verified historical snapshot as a new
// current version. The previous current version is snapshotted and moved to
// trash; history itself is never modified.
func (s *Server) handleWebHistoryRestore(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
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
	var form restoreRequest
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	if strings.TrimSpace(form.Platform) == "" || strings.TrimSpace(form.SHA) == "" ||
		strings.TrimSpace(form.Unit) == "" || strings.TrimSpace(form.SnapshotID) == "" ||
		strings.TrimSpace(form.ExpectedTargetRevision) == "" {
		writeError(w, http.StatusBadRequest, "bad_request", "platform, sha, unit, snapshot_id and expected_target_revision are required")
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
		writeError(w, http.StatusConflict, "stale_confirmation", "the target unit changed before restore; refresh history and confirm again")
		return
	}
	rec, snapshot, loadErr := loadUnitSnapshot(backend.cfg.Backend, unit.Path, form.SnapshotID)
	if loadErr != nil {
		writeStoreError(w, loadErr)
		return
	}
	if snapshot.doc.Kind != unit.Kind {
		writeError(w, http.StatusConflict, "incompatible_unit", "history snapshot kind does not match the target unit")
		return
	}
	if snapshot.doc.Unit.Platform != "" && !strings.EqualFold(snapshot.doc.Unit.Platform, game.Platform) {
		writeError(w, http.StatusConflict, "incompatible_unit", "history snapshot platform does not match the target game")
		return
	}
	if snapshot.doc.Unit.RomSHA256 != "" && !strings.EqualFold(snapshot.doc.Unit.RomSHA256, game.RomSHA256) {
		writeError(w, http.StatusConflict, "incompatible_unit", "history snapshot ROM hash does not match the target game")
		return
	}
	var snapshotFields map[string]json.RawMessage
	if err := json.Unmarshal(snapshot.metaRaw, &snapshotFields); err != nil {
		writeStoreError(w, integrityError("history snapshot meta.json is invalid: %v", err))
		return
	}
	if len(unit.Meta) > 0 {
		var currentFields map[string]json.RawMessage
		if err := json.Unmarshal(unit.Meta, &currentFields); err == nil {
			for _, field := range []string{"core", "state_format"} {
				oldValue, hasOld := snapshotFields[field]
				newValue, hasNew := currentFields[field]
				if hasOld && hasNew && string(oldValue) != string(newValue) {
					writeError(w, http.StatusConflict, "incompatible_unit", fmt.Sprintf("history snapshot %s is not compatible with the current unit", field))
					return
				}
			}
		}
	}
	nextVersion := unit.Version + 1
	snapshotFields["version"], _ = json.Marshal(nextVersion)
	snapshotFields["previous_version"], _ = json.Marshal(unit.Version)
	snapshotFields["device_id"], _ = json.Marshal("web-restore")
	snapshotFields["updated_at"], _ = json.Marshal(time.Now().UTC().Format(time.RFC3339))
	newMeta, marshalErr := json.Marshal(snapshotFields)
	if marshalErr != nil {
		writeError(w, http.StatusInternalServerError, "io", marshalErr.Error())
		return
	}
	trashed, commitErr := stageAndCommitUnit(backend.cfg.Backend, unit.Path, snapshot.files, newMeta, true, "restore")
	if commitErr != nil {
		writeStoreError(w, commitErr)
		return
	}
	s.markBackendIndexDirty(backend)
	s.recordAuditEvent(backend, map[string]any{
		"action":           "restore_as_new_version",
		"unit_path":        unit.Path,
		"snapshot_id":      rec.ID,
		"source_version":   rec.Version,
		"previous_version": unit.Version,
		"new_version":      nextVersion,
		"actor":            "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"backend":          backend.cfg.ID,
		"action":           "restored",
		"version":          nextVersion,
		"previous_version": unit.Version,
		"restored_from": map[string]any{
			"snapshot_id": rec.ID,
			"version":     rec.Version,
			"device_id":   rec.DeviceID,
		},
		"trashed": trashed,
	})
}
