package httpapi

import (
	"encoding/json"
	"fmt"
	"net/http"
	"path"
	"sort"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const maxSyncItems = 500

type syncSelection struct {
	Platform       string  `json:"platform"`
	SHA            string  `json:"sha"`
	Unit           string  `json:"unit"`
	Scope          string  `json:"scope,omitempty"`
	Overwrite      bool    `json:"overwrite,omitempty"`
	SourceRevision string  `json:"source_revision"`
	TargetRevision *string `json:"target_revision"`
}

type syncRequest struct {
	Target string          `json:"target"`
	Items  []syncSelection `json:"items"`
}

type syncFileDiff struct {
	Name       string `json:"name"`
	Status     string `json:"status"` // source_only, target_only, size, sha256
	SourceSize int64  `json:"source_size,omitempty"`
	TargetSize int64  `json:"target_size,omitempty"`
	SourceSHA  string `json:"source_sha,omitempty"`
	TargetSHA  string `json:"target_sha,omitempty"`
	Detail     string `json:"detail,omitempty"`
}

type syncUnitOption struct {
	Unit            string         `json:"unit"`
	Scope           string         `json:"scope,omitempty"`
	Version         uint64         `json:"version"`
	SourceRevision  string         `json:"source_revision"`
	UpdatedAt       string         `json:"updated_at,omitempty"`
	Bytes           int64          `json:"bytes"`
	Files           int            `json:"files"`
	Conflict        bool           `json:"conflict"`
	TargetExists    bool           `json:"target_exists"`
	TargetVersion   uint64         `json:"target_version,omitempty"`
	TargetRevision  string         `json:"target_revision,omitempty"`
	TargetUpdatedAt string         `json:"target_updated_at,omitempty"`
	TargetBytes     int64          `json:"target_bytes,omitempty"`
	TargetFiles     int            `json:"target_files,omitempty"`
	Identical       bool           `json:"identical"`
	Different       bool           `json:"different"`
	Overwrite       bool           `json:"overwrite"`
	Selectable      bool           `json:"selectable"`
	Reason          string         `json:"reason,omitempty"`
	Error           string         `json:"error,omitempty"`
	Diffs           []syncFileDiff `json:"diffs,omitempty"`
}

type syncGameOption struct {
	Platform string           `json:"platform"`
	SHA      string           `json:"sha"`
	Game     string           `json:"game"`
	Bytes    int64            `json:"bytes"`
	Units    []syncUnitOption `json:"units"`
}

type syncUnitResult struct {
	Platform      string `json:"platform"`
	SHA           string `json:"sha"`
	Unit          string `json:"unit"`
	Scope         string `json:"scope,omitempty"`
	Status        string `json:"status"` // copied, overwritten, skipped, failed
	Version       uint64 `json:"version,omitempty"`
	SourceVersion uint64 `json:"source_version,omitempty"`
	Bytes         int64  `json:"bytes,omitempty"`
	Detail        string `json:"detail,omitempty"`
	Trash         string `json:"trash,omitempty"`
}

type syncRunResult struct {
	Target      string           `json:"target"`
	Copied      int              `json:"copied"`
	Overwritten int              `json:"overwritten"`
	Skipped     int              `json:"skipped"`
	Failed      int              `json:"failed"`
	Bytes       int64            `json:"bytes"`
	Items       []syncUnitResult `json:"items"`
	Warning     string           `json:"warning,omitempty"`
}

func syncGameKey(platform, sha string) string {
	return platform + "\x00" + sha
}

func syncUnitKey(unit, scope string) string {
	return unit + "\x00" + scope
}

func syncFileMap(unit catalog.Unit) map[string]catalog.File {
	files := make(map[string]catalog.File, len(unit.Files))
	for _, file := range unit.Files {
		files[file.Name] = file
	}
	return files
}

// compareSyncUnit compares payload files only. meta.json is deliberately not
// compared because version and updated_at differ even when save data is equal.
func compareSyncUnit(source, target catalog.Unit) (bool, []syncFileDiff) {
	sourceFiles := syncFileMap(source)
	targetFiles := syncFileMap(target)
	names := make(map[string]bool, len(sourceFiles)+len(targetFiles))
	for name := range sourceFiles {
		names[name] = true
	}
	for name := range targetFiles {
		names[name] = true
	}
	sorted := make([]string, 0, len(names))
	for name := range names {
		sorted = append(sorted, name)
	}
	sort.Strings(sorted)
	diffs := make([]syncFileDiff, 0)
	for _, name := range sorted {
		sourceFile, hasSource := sourceFiles[name]
		targetFile, hasTarget := targetFiles[name]
		switch {
		case !hasTarget:
			diffs = append(diffs, syncFileDiff{
				Name: name, Status: "source_only",
				SourceSize: sourceFile.Size, SourceSHA: sourceFile.SHA256,
			})
		case !hasSource:
			diffs = append(diffs, syncFileDiff{
				Name: name, Status: "target_only",
				TargetSize: targetFile.Size, TargetSHA: targetFile.SHA256,
			})
		case sourceFile.Size != targetFile.Size:
			diffs = append(diffs, syncFileDiff{
				Name: name, Status: "size",
				SourceSize: sourceFile.Size, TargetSize: targetFile.Size,
				SourceSHA: sourceFile.SHA256, TargetSHA: targetFile.SHA256,
			})
		case sourceFile.SHA256 == "" || targetFile.SHA256 == "":
			diffs = append(diffs, syncFileDiff{
				Name: name, Status: "sha256",
				SourceSize: sourceFile.Size, TargetSize: targetFile.Size,
				SourceSHA: sourceFile.SHA256, TargetSHA: targetFile.SHA256,
				Detail: "缺少 SHA-256，无法确认内容相同",
			})
		case sourceFile.SHA256 != targetFile.SHA256:
			diffs = append(diffs, syncFileDiff{
				Name: name, Status: "sha256",
				SourceSize: sourceFile.Size, TargetSize: targetFile.Size,
				SourceSHA: sourceFile.SHA256, TargetSHA: targetFile.SHA256,
			})
		}
	}
	return len(diffs) == 0, diffs
}

func (s *Server) freshGames(state *webBackendState) ([]catalog.Game, *catalog.LayoutInfo, []string, error) {
	if state.cfg.Index != nil {
		if err := state.cfg.Index.EnsureFresh(); err != nil {
			return nil, nil, nil, err
		}
	}
	return s.loadGames(state)
}

func (s *Server) syncTargets(user *auth.User, sourceID string) []map[string]any {
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	result := make([]map[string]any, 0, len(s.webOrder))
	for _, id := range s.webOrder {
		state := s.webBackends[id]
		if state == nil || id == sourceID || !s.canAccessLibrary(user, state) {
			continue
		}
		result = append(result, map[string]any{
			"id":        state.cfg.ID,
			"name":      state.cfg.Name,
			"kind":      state.cfg.Kind,
			"read_only": state.cfg.ReadOnly,
		})
	}
	return result
}

func (s *Server) syncTargetState(user *auth.User, targetID string) (*webBackendState, bool) {
	s.webMu.RLock()
	state := s.webBackends[targetID]
	s.webMu.RUnlock()
	if state == nil || !s.canAccessLibrary(user, state) {
		return nil, false
	}
	return state, true
}

// handleWebLibrarySync serves /v1/web/libraries/{id}/sync.
func (s *Server) handleWebLibrarySync(w http.ResponseWriter, r *http.Request, sourceID string) {
	source, ok := s.libraryForRequest(r, sourceID)
	if !ok {
		writeError(w, http.StatusNotFound, "library_not_found", "library not found")
		return
	}
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		s.syncOptions(w, r, source)
	case http.MethodPost:
		if r.Header.Get(webCSRFHeader) != "1" {
			writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
			return
		}
		s.runSync(w, r, source)
	default:
		methodNotAllowed(w, "GET, HEAD, POST")
	}
}

func (s *Server) syncOptions(w http.ResponseWriter, r *http.Request, source *webBackendState) {
	user := userFromRequest(r)
	// Use the normal index TTL here instead of forcing a full scan on every
	// target switch. The sync POST rechecks the target and skips units that
	// already appeared, so a briefly stale conflict marker is safe.
	sourceGames, _, sourceWarnings, err := s.loadGames(source)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	targets := s.syncTargets(user, source.cfg.ID)
	targetID := strings.TrimSpace(r.URL.Query().Get("target"))
	if targetID == "" && len(targets) > 0 {
		targetID, _ = targets[0]["id"].(string)
	}
	var target *webBackendState
	if targetID != "" {
		var found bool
		target, found = s.syncTargetState(user, targetID)
		if !found {
			writeError(w, http.StatusBadRequest, "bad_request", "target library not found")
			return
		}
	}
	var targetGames []catalog.Game
	var targetLayout *catalog.LayoutInfo
	var targetWarnings []string
	if target != nil {
		targetGames, targetLayout, targetWarnings, err = s.loadGames(target)
		if err != nil {
			writeError(w, http.StatusInternalServerError, "io", err.Error())
			return
		}
	}
	targetReady := target != nil && targetLayout != nil && !target.cfg.ReadOnly
	targetUnits := make(map[string]map[string]*catalog.Unit)
	for _, game := range targetGames {
		gameKey := syncGameKey(game.Platform, game.RomSHA256)
		units := make(map[string]*catalog.Unit)
		for i := range game.Units {
			unit := &game.Units[i]
			units[syncUnitKey(unit.Kind, unit.Scope)] = unit
		}
		targetUnits[gameKey] = units
	}

	options := make([]syncGameOption, 0, len(sourceGames))
	for _, game := range sourceGames {
		gameKey := syncGameKey(game.Platform, game.RomSHA256)
		units := make([]syncUnitOption, 0, len(game.Units))
		for _, unit := range game.Units {
			option := syncUnitOption{
				Unit:           unit.Kind,
				Scope:          unit.Scope,
				Version:        unit.Version,
				SourceRevision: unitRevision(unit),
				UpdatedAt:      unit.UpdatedAt,
				Bytes:          unit.Bytes,
				Files:          len(unit.Files),
				Error:          unit.Error,
			}
			targetUnit := targetUnits[gameKey][syncUnitKey(unit.Kind, unit.Scope)]
			if targetUnit != nil {
				option.Conflict = true
				option.TargetExists = true
				option.TargetVersion = targetUnit.Version
				option.TargetRevision = unitRevision(*targetUnit)
				option.TargetUpdatedAt = targetUnit.UpdatedAt
				option.TargetBytes = targetUnit.Bytes
				option.TargetFiles = len(targetUnit.Files)
				option.Identical, option.Diffs = compareSyncUnit(unit, *targetUnit)
				option.Different = !option.Identical
			}
			if unit.Error != "" {
				option.Reason = "单元数据异常"
			} else if target == nil {
				option.Reason = "没有可用的目标库"
			} else if target.cfg.ReadOnly {
				option.Reason = "目标库为只读"
			} else if targetLayout == nil {
				option.Reason = "目标库缺少 layout.json"
			} else if targetUnit != nil && option.Identical {
				option.Reason = "目标已有相同内容，自动跳过"
			} else if targetUnit != nil {
				option.Selectable = true
				option.Overwrite = true
				option.Reason = "目标已有旧版本/内容不同，选择后会覆盖并先进入目标库回收站"
			} else {
				option.Selectable = true
			}
			units = append(units, option)
		}
		options = append(options, syncGameOption{
			Platform: game.Platform,
			SHA:      game.RomSHA256,
			Game:     game.Game,
			Bytes:    game.Bytes,
			Units:    units,
		})
	}
	warnings := append([]string{}, sourceWarnings...)
	warnings = append(warnings, targetWarnings...)
	selectedTarget := map[string]any{
		"id":        "",
		"name":      "",
		"ready":     false,
		"read_only": false,
	}
	if target != nil {
		selectedTarget["id"] = target.cfg.ID
		selectedTarget["name"] = target.cfg.Name
		selectedTarget["kind"] = target.cfg.Kind
		selectedTarget["ready"] = targetReady
		selectedTarget["read_only"] = target.cfg.ReadOnly
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":              true,
		"source":          map[string]any{"id": source.cfg.ID, "name": source.cfg.Name, "kind": source.cfg.Kind},
		"targets":         targets,
		"selected_target": selectedTarget,
		"target_ready":    targetReady,
		"games":           options,
		"warnings":        warnings,
	})
}

func (s *Server) runSync(w http.ResponseWriter, r *http.Request, source *webBackendState) {
	user := userFromRequest(r)
	var form syncRequest
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	targetID := strings.TrimSpace(form.Target)
	if targetID == "" {
		writeError(w, http.StatusBadRequest, "bad_request", "target is required")
		return
	}
	if targetID == source.cfg.ID {
		writeError(w, http.StatusBadRequest, "bad_request", "source and target must differ")
		return
	}
	target, ok := s.syncTargetState(user, targetID)
	if !ok {
		writeError(w, http.StatusBadRequest, "bad_request", "target library not found")
		return
	}
	if target.cfg.ReadOnly {
		writeError(w, http.StatusConflict, "read_only", "target library is read-only")
		return
	}
	if len(form.Items) == 0 {
		writeError(w, http.StatusBadRequest, "bad_request", "no items selected")
		return
	}
	if len(form.Items) > maxSyncItems {
		writeError(w, http.StatusBadRequest, "bad_request", fmt.Sprintf("too many items (max %d)", maxSyncItems))
		return
	}
	for _, selection := range form.Items {
		if strings.TrimSpace(selection.SourceRevision) == "" || selection.TargetRevision == nil {
			writeError(w, http.StatusBadRequest, "bad_request", "source_revision and target_revision are required for every item")
			return
		}
	}
	if recoverErr := s.ensureBackendRecovered(source); recoverErr != nil {
		writeError(w, http.StatusInternalServerError, "io", "recover source transactions: "+recoverErr.Error())
		return
	}
	if recoverErr := s.ensureBackendRecovered(target); recoverErr != nil {
		writeError(w, http.StatusInternalServerError, "io", "recover target transactions: "+recoverErr.Error())
		return
	}

	unlock := lockSyncPair(source, target)
	defer unlock()

	sourceGames, _, _, err := s.freshGames(source)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	targetGames, targetLayout, _, err := s.freshGames(target)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	if targetLayout == nil {
		writeError(w, http.StatusConflict, "conflict", "target library has no layout.json")
		return
	}

	sourceByGame := make(map[string]*catalog.Game, len(sourceGames))
	for i := range sourceGames {
		game := &sourceGames[i]
		sourceByGame[syncGameKey(game.Platform, game.RomSHA256)] = game
	}
	targetByGame := make(map[string]*catalog.Game, len(targetGames))
	targetUnits := make(map[string]map[string]*catalog.Unit)
	for i := range targetGames {
		game := &targetGames[i]
		key := syncGameKey(game.Platform, game.RomSHA256)
		targetByGame[key] = game
		units := make(map[string]*catalog.Unit)
		for j := range game.Units {
			unit := &game.Units[j]
			units[syncUnitKey(unit.Kind, unit.Scope)] = unit
		}
		targetUnits[key] = units
	}
	targetNamespace := ""
	if len(targetGames) > 0 {
		targetNamespace = targetGames[0].Namespace
	} else if target.cfg.Index != nil {
		if ns, nsErr := target.cfg.Index.Namespace(); nsErr == nil {
			targetNamespace = ns
		}
	} else {
		targetNamespace = target.catalog.CloudRoot()
	}

	// Preview revisions are checked only after taking the pair lock and
	// re-reading both stores. No target bytes are touched before every selected
	// item matches the exact versions the user previewed.
	for _, selection := range form.Items {
		gameKey := syncGameKey(selection.Platform, selection.SHA)
		unitKey := syncUnitKey(selection.Unit, selection.Scope)
		sourceGame := sourceByGame[gameKey]
		actualSourceRevision := ""
		if sourceGame != nil {
			for i := range sourceGame.Units {
				if sourceGame.Units[i].Kind == selection.Unit && sourceGame.Units[i].Scope == selection.Scope {
					actualSourceRevision = unitRevision(sourceGame.Units[i])
					break
				}
			}
		}
		actualTargetRevision := ""
		if targetUnit := targetUnits[gameKey][unitKey]; targetUnit != nil {
			actualTargetRevision = unitRevision(*targetUnit)
		}
		if actualSourceRevision == "" || actualSourceRevision != selection.SourceRevision ||
			actualTargetRevision != *selection.TargetRevision {
			detail := fmt.Sprintf("存档 %s/%s/%s 的源或目标已变化，请重新查看差异后再确认", selection.Platform, selection.SHA, selection.Unit)
			if selection.Scope != "" {
				detail = fmt.Sprintf("存档 %s/%s/%s(%s) 的源或目标已变化，请重新查看差异后再确认", selection.Platform, selection.SHA, selection.Unit, selection.Scope)
			}
			writeJSON(w, http.StatusConflict, map[string]any{
				"ok":       false,
				"error":    "stale_confirmation",
				"detail":   detail,
				"platform": selection.Platform,
				"sha":      selection.SHA,
				"unit":     selection.Unit,
				"scope":    selection.Scope,
			})
			return
		}
	}

	if target.cfg.Index != nil {
		target.cfg.Index.MarkDirty()
	}

	result := syncRunResult{Target: target.cfg.ID, Items: make([]syncUnitResult, 0, len(form.Items))}
	seen := make(map[string]bool)
	for _, selection := range form.Items {
		gameKey := syncGameKey(selection.Platform, selection.SHA)
		unitKey := syncUnitKey(selection.Unit, selection.Scope)
		item := syncUnitResult{
			Platform: selection.Platform,
			SHA:      selection.SHA,
			Unit:     selection.Unit,
			Scope:    selection.Scope,
		}
		dedupeKey := gameKey + "\x00" + unitKey
		if seen[dedupeKey] {
			item.Status = "skipped"
			item.Detail = "重复选择"
			result.Skipped++
			result.Items = append(result.Items, item)
			continue
		}
		seen[dedupeKey] = true
		sourceGame := sourceByGame[gameKey]
		if sourceGame == nil {
			item.Status = "failed"
			item.Detail = "源库中找不到该游戏"
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		var sourceUnit *catalog.Unit
		for i := range sourceGame.Units {
			unit := &sourceGame.Units[i]
			if unit.Kind == selection.Unit && unit.Scope == selection.Scope {
				sourceUnit = unit
				break
			}
		}
		if sourceUnit == nil {
			item.Status = "failed"
			item.Detail = "源库中找不到该存档单元"
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		if sourceUnit.Error != "" {
			item.Status = "failed"
			item.Detail = sourceUnit.Error
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		targetGame := targetByGame[gameKey]
		targetUnit := targetUnits[gameKey][unitKey]
		targetGameDir := ""
		if targetGame != nil {
			targetGameDir = targetGame.Dir
		} else {
			targetGameDir = path.Join(targetNamespace, sourceGame.Platform, sourceGame.RomSHA256)
		}
		destDir := ""
		overwrite := false
		if targetUnit != nil {
			identical, _ := compareSyncUnit(*sourceUnit, *targetUnit)
			if identical {
				item.Status = "skipped"
				item.Detail = "目标已有相同内容"
				result.Skipped++
				result.Items = append(result.Items, item)
				continue
			}
			if !selection.Overwrite {
				item.Status = "skipped"
				item.Detail = "目标已有不同内容；未选择覆盖"
				result.Skipped++
				result.Items = append(result.Items, item)
				continue
			}
			if targetGame == nil || targetUnit.Path == targetGame.Dir ||
				!strings.HasPrefix(targetUnit.Path, targetGame.Dir+"/") {
				item.Status = "failed"
				item.Detail = "目标存档路径不在目标游戏目录内"
				result.Failed++
				result.Items = append(result.Items, item)
				continue
			}
			destDir = targetUnit.Path
			overwrite = true
		} else {
			suffix := strings.TrimPrefix(sourceUnit.Path, sourceGame.Dir+"/")
			if suffix == "" || suffix == sourceUnit.Path || strings.HasPrefix(suffix, "/") {
				item.Status = "failed"
				item.Detail = "源存档路径不在游戏目录内"
				result.Failed++
				result.Items = append(result.Items, item)
				continue
			}
			destDir = path.Join(targetGameDir, suffix)
			// Recheck the destination after taking the write lock: another
			// request may have copied the same unit while this batch was being
			// prepared. A non-404 read error must not be treated as "absent".
			if _, existsErr := target.cfg.Backend.Get(path.Join(destDir, catalog.MetaName)); existsErr == nil {
				if !selection.Overwrite {
					item.Status = "skipped"
					item.Detail = "目标已有存档；未选择覆盖"
					result.Skipped++
					result.Items = append(result.Items, item)
					continue
				}
				overwrite = true
			} else if existsErr.Status != http.StatusNotFound {
				item.Status = "failed"
				item.Detail = existsErr.Message
				result.Failed++
				result.Items = append(result.Items, item)
				continue
			}
		}
		verified, verifyErr := readVerifiedUnit(source.cfg.Backend, sourceUnit.Path)
		if verifyErr != nil {
			item.Status = "failed"
			item.Detail = verifyErr.Message
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		importMeta, metaErr := buildImportedMetaRaw(verified, source, targetUnit)
		if metaErr != nil {
			item.Status = "failed"
			item.Detail = metaErr.Message
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		var importedVersion uint64
		_ = json.Unmarshal(importMetaField(importMeta, "version"), &importedVersion)
		trashed, commitErr := stageAndCommitUnit(target.cfg.Backend, destDir, verified.files, importMeta, overwrite, "library_import")
		if commitErr != nil {
			item.Status = "failed"
			item.Detail = commitErr.Message
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		copied := verified.total
		item.Status = "copied"
		item.Bytes = copied
		item.Version = importedVersion
		item.SourceVersion = sourceUnit.Version
		if overwrite {
			item.Status = "overwritten"
			item.Trash = trashed
			result.Overwritten++
		} else {
			result.Copied++
		}
		result.Bytes += copied
		result.Items = append(result.Items, item)
		if targetUnits[gameKey] == nil {
			targetUnits[gameKey] = make(map[string]*catalog.Unit)
		}
		targetUnits[gameKey][unitKey] = &catalog.Unit{
			Kind:  selection.Unit,
			Scope: selection.Scope,
			Path:  destDir,
		}
		if targetGame == nil {
			targetByGame[gameKey] = &catalog.Game{Dir: targetGameDir}
		}
	}
	if target.cfg.Index != nil {
		target.cfg.Index.MarkDirty()
		if refreshErr := target.cfg.Index.EnsureFresh(); refreshErr != nil {
			result.Warning = "目标库索引刷新失败：" + refreshErr.Error()
		}
	}
	status := http.StatusOK
	succeeded := result.Failed == 0
	if !succeeded {
		status = http.StatusMultiStatus
	}
	writeJSON(w, status, map[string]any{
		"ok":     succeeded,
		"result": result,
	})
}

// importMetaField is split out so tests and callers can read the rewritten
// version without parsing the whole manifest twice.
func importMetaField(raw []byte, key string) json.RawMessage {
	var fields map[string]json.RawMessage
	if json.Unmarshal(raw, &fields) != nil {
		return nil
	}
	return fields[key]
}

func buildImportedMetaRaw(sourceUnit *verifiedUnit, source *webBackendState, targetUnit *catalog.Unit) ([]byte, *storage.Error) {
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(sourceUnit.metaRaw, &fields); err != nil {
		return nil, integrityError("source meta.json is invalid: %v", err)
	}
	var nextVersion uint64 = 1
	if targetUnit != nil {
		nextVersion = targetUnit.Version + 1
	}
	fields["version"], _ = json.Marshal(nextVersion)
	if targetUnit != nil {
		fields["previous_version"], _ = json.Marshal(targetUnit.Version)
	} else {
		delete(fields, "previous_version")
	}
	fields["device_id"], _ = json.Marshal("web-import")
	importedAt := time.Now().UTC().Format(time.RFC3339)
	fields["updated_at"], _ = json.Marshal(importedAt)
	provenance := map[string]any{
		"library_id":     source.cfg.ID,
		"library_name":   source.cfg.Name,
		"version":        sourceUnit.doc.Version,
		"meta_sha256":    sha256Hex(sourceUnit.metaRaw),
		"aggregate_hash": sourceUnit.doc.AggregateHash,
		"imported_at":    importedAt,
	}
	fields["imported_from"], _ = json.Marshal(provenance)
	raw, err := json.Marshal(fields)
	if err != nil {
		return nil, &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: err.Error()}
	}
	return raw, nil
}

func lockSyncPair(source, target *webBackendState) func() {
	first, second := source, target
	if first.cfg.ID > second.cfg.ID {
		first, second = second, first
	}
	first.writeMu.Lock()
	second.writeMu.Lock()
	return func() {
		second.writeMu.Unlock()
		first.writeMu.Unlock()
	}
}
