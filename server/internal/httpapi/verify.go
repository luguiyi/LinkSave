package httpapi

import (
	"net/http"
	"time"
)

type verifyIssue struct {
	Scope      string `json:"scope"`
	Platform   string `json:"platform,omitempty"`
	RomSHA256  string `json:"rom_sha256,omitempty"`
	Unit       string `json:"unit,omitempty"`
	UnitScope  string `json:"unit_scope,omitempty"`
	SnapshotID string `json:"snapshot_id,omitempty"`
	Path       string `json:"path,omitempty"`
	Code       string `json:"code"`
	Detail     string `json:"detail"`
}

// handleWebVerify recomputes hashes from actual bytes for every active unit and
// every immutable history snapshot. It never modifies data; callers decide how
// to repair an issue.
func (s *Server) handleWebVerify(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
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
	activeUnits := 0
	historySnapshots := 0
	issues := make([]verifyIssue, 0)
	for gi := range games {
		game := &games[gi]
		for ui := range game.Units {
			unit := &game.Units[ui]
			activeUnits++
			if unit.Error != "" {
				issues = append(issues, verifyIssue{
					Scope: "active", Platform: game.Platform, RomSHA256: game.RomSHA256,
					Unit: unit.Kind, UnitScope: unit.Scope, Path: unit.Path,
					Code: "invalid_unit", Detail: unit.Error,
				})
				continue
			}
			if _, verifyErr := readVerifiedUnit(backend.cfg.Backend, unit.Path); verifyErr != nil {
				issues = append(issues, verifyIssue{
					Scope: "active", Platform: game.Platform, RomSHA256: game.RomSHA256,
					Unit: unit.Kind, UnitScope: unit.Scope, Path: unit.Path,
					Code: verifyErr.Code, Detail: verifyErr.Message,
				})
			}
			records, listErr := listUnitSnapshots(backend.cfg.Backend, unit.Path)
			if listErr != nil {
				issues = append(issues, verifyIssue{
					Scope: "history", Platform: game.Platform, RomSHA256: game.RomSHA256,
					Unit: unit.Kind, UnitScope: unit.Scope, Path: unit.Path,
					Code: listErr.Code, Detail: listErr.Message,
				})
				continue
			}
			for _, record := range records {
				historySnapshots++
				if _, _, snapErr := loadUnitSnapshot(backend.cfg.Backend, unit.Path, record.ID); snapErr != nil {
					issues = append(issues, verifyIssue{
						Scope: "history", Platform: game.Platform, RomSHA256: game.RomSHA256,
						Unit: unit.Kind, UnitScope: unit.Scope, SnapshotID: record.ID, Path: unit.Path,
						Code: snapErr.Code, Detail: snapErr.Message,
					})
				}
			}
		}
	}
	healthy := len(issues) == 0
	s.recordAuditEvent(backend, map[string]any{
		"action": "verify_library", "healthy": healthy, "active_units": activeUnits,
		"history_snapshots": historySnapshots, "issue_count": len(issues), "actor": "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":                true,
		"healthy":           healthy,
		"backend":           backend.cfg.ID,
		"checked_at":        time.Now().UTC().Format(time.RFC3339),
		"active_units":      activeUnits,
		"history_snapshots": historySnapshots,
		"issue_count":       len(issues),
		"issues":            issues,
	})
}
