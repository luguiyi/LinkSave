package httpapi

import (
	"fmt"
	"net/http"
	"path"
	"sort"
	"strings"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const maxSyncItems = 500

type syncSelection struct {
	Platform  string `json:"platform"`
	SHA       string `json:"sha"`
	Unit      string `json:"unit"`
	Scope     string `json:"scope,omitempty"`
	Overwrite bool   `json:"overwrite,omitempty"`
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
	UpdatedAt       string         `json:"updated_at,omitempty"`
	Bytes           int64          `json:"bytes"`
	Files           int            `json:"files"`
	Conflict        bool           `json:"conflict"`
	TargetExists    bool           `json:"target_exists"`
	TargetVersion   uint64         `json:"target_version,omitempty"`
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
	Platform string `json:"platform"`
	SHA      string `json:"sha"`
	Unit     string `json:"unit"`
	Scope    string `json:"scope,omitempty"`
	Status   string `json:"status"` // copied, overwritten, skipped, failed
	Bytes    int64  `json:"bytes,omitempty"`
	Detail   string `json:"detail,omitempty"`
	Trash    string `json:"trash,omitempty"`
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
				Unit:      unit.Kind,
				Scope:     unit.Scope,
				Version:   unit.Version,
				UpdatedAt: unit.UpdatedAt,
				Bytes:     unit.Bytes,
				Files:     len(unit.Files),
				Error:     unit.Error,
			}
			targetUnit := targetUnits[gameKey][syncUnitKey(unit.Kind, unit.Scope)]
			if targetUnit != nil {
				option.Conflict = true
				option.TargetExists = true
				option.TargetVersion = targetUnit.Version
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

	unlock := lockSyncPair(source, target)
	defer unlock()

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
		if overwrite {
			trashed, trashErr := s.moveToTrash(target, destDir)
			if trashErr != nil {
				item.Status = "failed"
				item.Detail = "移动目标旧版本到回收站失败：" + trashErr.Message
				result.Failed++
				result.Items = append(result.Items, item)
				continue
			}
			item.Trash = trashed
		}
		copied, copyErr := copySyncUnit(source, target, *sourceUnit, destDir)
		if copyErr != nil {
			item.Status = "failed"
			item.Detail = copyErr.Message
			result.Failed++
			result.Items = append(result.Items, item)
			continue
		}
		item.Status = "copied"
		item.Bytes = copied
		if overwrite {
			item.Status = "overwritten"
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
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":     true,
		"result": result,
	})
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

func copySyncUnit(source, target *webBackendState, unit catalog.Unit, destDir string) (int64, *storage.Error) {
	meta, err := source.cfg.Backend.Get(path.Join(unit.Path, catalog.MetaName))
	if err != nil {
		return 0, err
	}
	if _, err := target.cfg.Backend.Mkdir(destDir); err != nil {
		return 0, err
	}
	var total int64
	for _, file := range unit.Files {
		if file.Name == "" || file.Name == catalog.MetaName || path.Base(file.Name) != file.Name {
			return total, &storage.Error{Status: 409, Code: "conflict", Message: "source unit has an invalid file name"}
		}
		data, getErr := source.cfg.Backend.Get(path.Join(unit.Path, file.Name))
		if getErr != nil {
			return total, getErr
		}
		if _, putErr := target.cfg.Backend.Put(path.Join(destDir, file.Name), data); putErr != nil {
			return total, putErr
		}
		total += int64(len(data))
	}
	if _, putErr := target.cfg.Backend.Put(path.Join(destDir, catalog.MetaName), meta); putErr != nil {
		return total, putErr
	}
	return total, nil
}
