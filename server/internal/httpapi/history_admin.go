package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"
	"time"
)

type historyPinRequest struct {
	Platform   string `json:"platform"`
	SHA        string `json:"sha"`
	Unit       string `json:"unit"`
	Scope      string `json:"scope,omitempty"`
	SnapshotID string `json:"snapshot_id"`
	Pinned     bool   `json:"pinned"`
}

type historyPruneRequest struct {
	Platform   string `json:"platform"`
	SHA        string `json:"sha"`
	Unit       string `json:"unit"`
	Scope      string `json:"scope,omitempty"`
	KeepLast   int    `json:"keep_last"`
	MaxAgeDays int    `json:"max_age_days"`
	MaxBytes   int64  `json:"max_bytes"`
	DryRun     bool   `json:"dry_run"`
}

func (s *Server) handleWebHistoryPin(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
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
	var form historyPinRequest
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	if strings.TrimSpace(form.Platform) == "" || strings.TrimSpace(form.SHA) == "" ||
		strings.TrimSpace(form.Unit) == "" || !validSnapshotID(form.SnapshotID) {
		writeError(w, http.StatusBadRequest, "bad_request", "platform, sha, unit and snapshot_id are required")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	_, unit := findHistoryUnit(games, form.Platform, form.SHA, form.Unit, form.Scope)
	if unit == nil {
		writeError(w, http.StatusNotFound, "not_found", "unit not found")
		return
	}
	rec, _, loadErr := loadUnitSnapshot(backend.cfg.Backend, unit.Path, form.SnapshotID)
	if loadErr != nil {
		writeStoreError(w, loadErr)
		return
	}
	rec.Pinned = form.Pinned
	raw, marshalErr := json.Marshal(rec)
	if marshalErr != nil {
		writeError(w, http.StatusInternalServerError, "io", marshalErr.Error())
		return
	}
	if _, putErr := backend.cfg.Backend.Put(snapshotRecordPath(unit.Path, rec.ID), raw); putErr != nil {
		writeStoreError(w, putErr)
		return
	}
	s.recordAuditEvent(backend, map[string]any{
		"action": "history_pin", "unit_path": unit.Path, "snapshot_id": rec.ID,
		"pinned": rec.Pinned, "actor": "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "snapshot_id": rec.ID, "pinned": rec.Pinned})
}

func (s *Server) handleWebHistoryPrune(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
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
	var form historyPruneRequest
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	if strings.TrimSpace(form.Platform) == "" || strings.TrimSpace(form.SHA) == "" || strings.TrimSpace(form.Unit) == "" {
		writeError(w, http.StatusBadRequest, "bad_request", "platform, sha and unit are required")
		return
	}
	if form.KeepLast < 0 || form.MaxAgeDays < 0 || form.MaxBytes < 0 {
		writeError(w, http.StatusBadRequest, "bad_request", "retention limits must not be negative")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	_, unit := findHistoryUnit(games, form.Platform, form.SHA, form.Unit, form.Scope)
	if unit == nil {
		writeError(w, http.StatusNotFound, "not_found", "unit not found")
		return
	}
	records, listErr := listUnitSnapshots(backend.cfg.Backend, unit.Path)
	if listErr != nil {
		writeStoreError(w, listErr)
		return
	}
	keep := make([]bool, len(records))
	reasonKept := make([]string, len(records))
	totalKept := int64(0)
	for i, rec := range records {
		keep[i] = true
		if rec.Pinned {
			reasonKept[i] = "pinned"
		} else if i == 0 {
			reasonKept[i] = "latest_verified"
		}
		totalKept += rec.TotalBytes
	}
	// Count: keep the newest N unpinned snapshots.
	keptByCount := 0
	for i, rec := range records {
		if rec.Pinned {
			continue
		}
		if keptByCount < form.KeepLast {
			keptByCount++
			if reasonKept[i] == "" {
				reasonKept[i] = "keep_last"
			}
			continue
		}
		if reasonKept[i] == "latest_verified" {
			continue
		}
		keep[i] = false
	}
	// Age: retain snapshots newer than max_age_days. Invalid/missing dates are
	// treated conservatively as old.
	if form.MaxAgeDays > 0 {
		cutoff := time.Now().UTC().Add(-time.Duration(form.MaxAgeDays) * 24 * time.Hour)
		for i, rec := range records {
			created, parseErr := time.Parse(time.RFC3339Nano, rec.CreatedAt)
			if parseErr == nil && created.After(cutoff) {
				if !keep[i] {
					totalKept += rec.TotalBytes
				}
				keep[i] = true
				if reasonKept[i] == "" {
					reasonKept[i] = "within_age"
				}
			}
		}
	}
	// Drop bytes of entries now marked for removal.
	totalKept = 0
	for i, rec := range records {
		if keep[i] {
			totalKept += rec.TotalBytes
		}
	}
	// Size: remove the oldest non-protected kept snapshots until under cap.
	if form.MaxBytes > 0 && totalKept > form.MaxBytes {
		for i := len(records) - 1; i >= 0 && totalKept > form.MaxBytes; i-- {
			if !keep[i] || reasonKept[i] == "pinned" || reasonKept[i] == "latest_verified" {
				continue
			}
			keep[i] = false
			totalKept -= records[i].TotalBytes
		}
	}
	removed := make([]string, 0)
	kept := make([]string, 0)
	freed := int64(0)
	plan := make([]map[string]any, 0)
	for i, rec := range records {
		entry := map[string]any{
			"snapshot_id": rec.ID, "version": rec.Version, "bytes": rec.TotalBytes,
			"pinned": rec.Pinned, "keep": keep[i], "reason": reasonKept[i],
		}
		plan = append(plan, entry)
		if keep[i] {
			kept = append(kept, rec.ID)
			continue
		}
		if !form.DryRun {
			if _, removeErr := backend.cfg.Backend.RemoveTree(snapshotRootPath(unit.Path, rec.ID)); removeErr != nil && removeErr.Status != http.StatusNotFound {
				writeStoreError(w, removeErr)
				return
			}
		}
		removed = append(removed, rec.ID)
		freed += rec.TotalBytes
	}
	if !form.DryRun {
		s.recordAuditEvent(backend, map[string]any{
			"action": "history_prune", "unit_path": unit.Path, "removed": removed,
			"kept": kept, "freed_bytes": freed, "keep_last": form.KeepLast,
			"max_age_days": form.MaxAgeDays, "max_bytes": form.MaxBytes, "actor": "web",
		})
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "dry_run": form.DryRun, "kept": kept, "removed": removed,
		"freed_bytes": freed, "remaining_bytes": totalKept, "plan": plan,
	})
}
