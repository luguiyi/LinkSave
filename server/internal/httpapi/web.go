// Web management page and its JSON API.
//
// The page itself is embedded in the binary (see internal/webui); these
// handlers only expose read-only catalog data plus guarded delete-one-unit /
// delete-one-game operations. All mutating UI requests must carry
// X-LinkSave-Web: 1 so a cross-site page cannot trigger a Basic-auth-backed
// delete.

package httpapi

import (
	"mime"
	"net/http"
	"path"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
	"github.com/luguiyi/linksave-server/internal/webui"
)

const webCSRFHeader = "X-LinkSave-Web"

const webCSP = "default-src 'self'; script-src 'self'; style-src 'self'; " +
	"img-src 'self' data:; connect-src 'self'; base-uri 'none'; " +
	"form-action 'none'; frame-ancestors 'none'"

func (s *Server) registerWebRoutes() {
	s.mux.HandleFunc("/v1/web/session", s.handleWebSession)
	s.mux.HandleFunc("/v1/web/login", s.handleWebLogin)
	s.mux.HandleFunc("/v1/web/logout", s.handleWebLogout)
	s.mux.HandleFunc("/v1/web/backends", s.authWeb(s.handleWebBackends))
	s.mux.HandleFunc("/v1/web/libraries", s.authWeb(s.handleWebLibraries))
	s.mux.HandleFunc("/v1/web/libraries/", s.authWeb(s.handleWebLibraryScoped))
	s.mux.HandleFunc("/v1/web/users", s.authAdmin(s.handleWebUsers))
	s.mux.HandleFunc("/v1/web/users/", s.authAdmin(s.handleWebUser))
	s.mux.HandleFunc("/v1/web/webdav", s.authAdmin(s.handleWebDAVConnections))
	s.mux.HandleFunc("/v1/web/webdav/", s.authAdmin(s.handleWebDAVConnection))
	s.mux.HandleFunc("/v1/web/s3", s.authAdmin(s.handleS3Connections))
	s.mux.HandleFunc("/v1/web/s3/", s.authAdmin(s.handleS3Connection))
	s.mux.HandleFunc("/v1/web/overview", s.authWeb(s.handleWebOverview))
	s.mux.HandleFunc("/v1/web/games", s.authWeb(s.handleWebGames))
	s.mux.HandleFunc("/v1/web/game", s.authWeb(s.handleWebGame))
	s.mux.HandleFunc("/v1/web/sav", s.authWeb(s.handleWebSavUpload))
	s.mux.HandleFunc("/v1/web/state", s.authWeb(s.handleWebStateUpload))
	s.mux.HandleFunc("/v1/web/trash", s.authWeb(s.handleWebTrash))
	s.mux.HandleFunc("/v1/web/trash/download", s.authWeb(s.handleWebTrashDownload))
	s.mux.HandleFunc("/v1/web/unit", s.authWeb(s.handleWebUnit))
	s.mux.HandleFunc("/v1/web/download", s.authWeb(s.handleWebDownload))
	s.mux.HandleFunc("/v1/web/preview", s.authWeb(s.handleWebPreview))
	s.mux.HandleFunc("/assets/", s.handleWebAsset)
	// The catch-all serves the SPA; unknown /v1/ paths still return JSON 404.
	s.mux.HandleFunc("/", s.handleWebIndex)
}

func (s *Server) handleWebIndex(w http.ResponseWriter, r *http.Request) {
	if strings.HasPrefix(r.URL.Path, "/v1/") {
		writeError(w, http.StatusNotFound, "not_found", "unknown API endpoint")
		return
	}
	if r.URL.Path == "/favicon.ico" {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	setWebHeaders(w)
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		html := string(webui.Index())
		assetVersion := Version
		html = strings.ReplaceAll(html, "/assets/app.css", "/assets/app.css?v="+assetVersion)
		html = strings.ReplaceAll(html, "/assets/app.js", "/assets/app.js?v="+assetVersion)
		_, _ = w.Write([]byte(html))
	}
}

func (s *Server) handleWebAsset(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	name := strings.TrimPrefix(r.URL.Path, "/assets/")
	data, contentType, ok := webui.Asset(name)
	if !ok {
		writeError(w, http.StatusNotFound, "not_found", "asset not found")
		return
	}
	setWebHeaders(w)
	w.Header().Set("Content-Type", contentType)
	if r.URL.Query().Get("v") != "" {
		// The index embeds the server version in this query, so a versioned
		// asset URL can be cached forever and changes on every release.
		w.Header().Set("Cache-Control", "private, max-age=31536000, immutable")
	} else {
		// Direct visits without a version must not keep a stale UI.
		w.Header().Set("Cache-Control", "no-cache")
	}
	w.Header().Set("Content-Length", strconv.Itoa(len(data)))
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		_, _ = w.Write(data)
	}
}

func (s *Server) libraryInfo(state *webBackendState) map[string]any {
	info := map[string]any{
		"id":         state.cfg.ID,
		"name":       state.cfg.Name,
		"kind":       state.cfg.Kind,
		"root":       state.cfg.Backend.Root(),
		"max_body":   state.cfg.Backend.MaxBody(),
		"read_only":  state.cfg.ReadOnly,
		"default":    state.cfg.ID == s.webDefault,
		"owner":      state.cfg.Owner,
		"admin_only": state.cfg.AdminOnly,
		"status":     "online",
		"warnings":   []string{},
	}
	games, layout, warnings, err := s.loadGames(state)
	if err != nil {
		info["status"] = "error"
		info["last_error"] = err.Error()
		info["stats"] = map[string]any{
			"games": 0, "units": 0, "files": 0, "bytes": 0, "platforms": 0,
		}
		return info
	}
	summary := catalog.Summarize(games, warnings)
	if summary.Warnings != nil {
		info["warnings"] = summary.Warnings
	}
	info["stats"] = summary.Stats
	info["layout"] = layout
	return info
}

func (s *Server) canAccessLibrary(user *auth.User, state *webBackendState) bool {
	if state == nil {
		return false
	}
	if s.users == nil {
		return true
	}
	if user == nil {
		return false
	}
	if user.Role == auth.RoleAdmin {
		return true
	}
	if state.cfg.AdminOnly || state.cfg.Kind != "local" {
		return false
	}
	return state.cfg.Owner != "" && state.cfg.Owner == user.Username
}

func (s *Server) libraryPayloadFor(user *auth.User) []map[string]any {
	s.webMu.RLock()
	states := make([]*webBackendState, 0, len(s.webOrder))
	for _, id := range s.webOrder {
		if state := s.webBackends[id]; state != nil {
			states = append(states, state)
		}
	}
	s.webMu.RUnlock()

	libraries := make([]map[string]any, len(states))
	var wait sync.WaitGroup
	for index, state := range states {
		if !s.canAccessLibrary(user, state) {
			continue
		}
		wait.Add(1)
		go func(slot int, current *webBackendState) {
			defer wait.Done()
			libraries[slot] = s.libraryInfo(current)
		}(index, state)
	}
	wait.Wait()
	result := make([]map[string]any, 0, len(libraries))
	for _, library := range libraries {
		if library != nil {
			result = append(result, library)
		}
	}
	return result
}

func (s *Server) libraryForRequest(r *http.Request, id string) (*webBackendState, bool) {
	s.webMu.RLock()
	state := s.webBackends[id]
	s.webMu.RUnlock()
	if state == nil {
		return nil, false
	}
	if !s.canAccessLibrary(userFromRequest(r), state) {
		return nil, false
	}
	return state, true
}

func (s *Server) defaultLibraryFor(user *auth.User) string {
	if s.users == nil || user == nil || user.Role == auth.RoleAdmin {
		return s.webDefault
	}
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	for _, id := range s.webOrder {
		if state := s.webBackends[id]; state != nil && s.canAccessLibrary(user, state) {
			return id
		}
	}
	return s.webDefault
}

func (s *Server) handleWebLibraries(w http.ResponseWriter, r *http.Request) {
	if !allowRead(w, r) {
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":        true,
		"libraries": s.libraryPayloadFor(userFromRequest(r)),
		"default":   s.defaultLibraryFor(userFromRequest(r)),
	})
}

func (s *Server) handleWebBackends(w http.ResponseWriter, r *http.Request) {
	if !allowRead(w, r) {
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":       true,
		"backends": s.libraryPayloadFor(userFromRequest(r)),
		"default":  s.defaultLibraryFor(userFromRequest(r)),
	})
}

func requestWithBackend(r *http.Request, id string) *http.Request {
	clone := r.Clone(r.Context())
	u := *r.URL
	query := u.Query()
	query.Set("backend", id)
	u.RawQuery = query.Encode()
	clone.URL = &u
	return clone
}

// handleWebLibraryScoped serves /v1/web/libraries/{id}/... and delegates to the
// legacy handlers with a backend query. The legacy endpoints remain as
// compatibility aliases for old pages/scripts.
func (s *Server) handleWebLibraryScoped(w http.ResponseWriter, r *http.Request) {
	rest := strings.TrimPrefix(r.URL.Path, "/v1/web/libraries")
	rest = strings.Trim(rest, "/")
	if rest == "" {
		s.handleWebLibraries(w, r)
		return
	}
	parts := strings.Split(rest, "/")
	id := parts[0]
	state, ok := s.libraryForRequest(r, id)
	if !ok {
		writeError(w, http.StatusNotFound, "library_not_found", "library not found")
		return
	}
	if recoverErr := s.ensureBackendRecovered(state); recoverErr != nil {
		writeError(w, http.StatusInternalServerError, "io", "recover interrupted transactions: "+recoverErr.Error())
		return
	}
	scoped := requestWithBackend(r, id)
	if len(parts) == 1 {
		s.handleWebOverview(w, scoped)
		return
	}
	switch strings.Join(parts[1:], "/") {
	case "overview":
		s.handleWebOverview(w, scoped)
	case "games":
		s.handleWebGames(w, scoped)
	case "game":
		s.handleWebGame(w, scoped)
	case "sav":
		s.handleWebSavUpload(w, scoped)
	case "state":
		s.handleWebStateUpload(w, scoped)
	case "unit":
		s.handleWebUnit(w, scoped)
	case "download":
		s.handleWebDownload(w, scoped)
	case "preview":
		s.handleWebPreview(w, scoped)
	case "trash":
		s.handleWebTrash(w, scoped)
	case "trash/download":
		s.handleWebTrashDownload(w, scoped)
	case "trash/restore":
		s.handleWebTrashRestore(w, scoped, state)
	case "sync":
		s.handleWebLibrarySync(w, scoped, id)
	case "history":
		s.handleWebHistory(w, scoped, state)
	case "history/restore":
		s.handleWebHistoryRestore(w, scoped, state)
	case "history/pin":
		s.handleWebHistoryPin(w, scoped, state)
	case "history/prune":
		s.handleWebHistoryPrune(w, scoped, state)
	case "verify":
		s.handleWebVerify(w, scoped, state)
	case "conflicts":
		s.handleWebConflicts(w, scoped, state)
	case "conflicts/restore":
		s.handleWebConflictRestore(w, scoped, state)
	case "export":
		s.handleWebExport(w, scoped, state)
	case "import":
		s.handleWebImport(w, scoped, state)
	case "audit":
		s.handleWebAudit(w, scoped, state)
	case "local-conflicts/inspect":
		s.handleWebLocalConflictInspect(w, scoped, state)
	case "local-conflicts/restore":
		s.handleWebLocalConflictRestore(w, scoped, state)
	default:
		writeError(w, http.StatusNotFound, "not_found", "unknown library endpoint")
	}
}

func (s *Server) selectWebBackend(w http.ResponseWriter, r *http.Request) (*webBackendState, bool) {
	user := userFromRequest(r)
	id := strings.TrimSpace(r.URL.Query().Get("backend"))
	if id == "" {
		id = s.defaultLibraryFor(user)
	}
	s.webMu.RLock()
	state := s.webBackends[id]
	s.webMu.RUnlock()
	if state == nil {
		writeError(w, http.StatusBadRequest, "bad_request", "unknown backend")
		return nil, false
	}
	if !s.canAccessLibrary(user, state) {
		writeError(w, http.StatusNotFound, "library_not_found", "library not found")
		return nil, false
	}
	if recoverErr := s.ensureBackendRecovered(state); recoverErr != nil {
		writeError(w, http.StatusInternalServerError, "io", "recover interrupted transactions: "+recoverErr.Error())
		return nil, false
	}
	return state, true
}

func (s *Server) loadGames(backend *webBackendState) ([]catalog.Game, *catalog.LayoutInfo, []string, error) {
	if backend.cfg.Index != nil {
		games, layout, warnings, err := backend.cfg.Index.Games()
		if err == nil {
			return games, layout, warnings, nil
		}
		if s.logger != nil {
			s.logger.Printf("web: index query for %s failed, falling back to scan: %v", backend.cfg.ID, err)
		}
	}
	return backend.catalog.Games()
}

func (s *Server) loadGame(backend *webBackendState, platform, sha string) (*catalog.Game, *catalog.LayoutInfo, []string, error) {
	if backend.cfg.Index != nil {
		game, layout, warnings, err := backend.cfg.Index.Game(platform, sha)
		if err == nil {
			return game, layout, warnings, nil
		}
		if s.logger != nil {
			s.logger.Printf("web: index query for %s failed, falling back to scan: %v", backend.cfg.ID, err)
		}
	}
	return backend.catalog.Game(platform, sha)
}

func (s *Server) webNamespace(backend *webBackendState, games []catalog.Game) string {
	if backend.cfg.Index != nil {
		if namespace, err := backend.cfg.Index.Namespace(); err == nil {
			return namespace
		}
	}
	if len(games) > 0 {
		return games[0].Namespace
	}
	return backend.catalog.CloudRoot()
}

func (s *Server) handleWebOverview(w http.ResponseWriter, r *http.Request) {
	if !allowRead(w, r) {
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	games, layout, warnings, err := s.loadGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	summary := catalog.Summarize(games, warnings)
	if summary.Warnings == nil {
		summary.Warnings = []string{}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":           true,
		"version":      Version,
		"root":         backend.cfg.Backend.Root(),
		"namespace":    s.webNamespace(backend, games),
		"auth":         s.authenticationEnabled(),
		"max_body":     backend.cfg.Backend.MaxBody(),
		"layout":       layout,
		"stats":        summary.Stats,
		"platforms":    summary.Platforms,
		"recent":       summary.Recent,
		"warnings":     summary.Warnings,
		"generated_at": time.Now().UTC().Format(time.RFC3339),
		"backend":      backend.cfg.ID,
		"backend_name": backend.cfg.Name,
		"backend_kind": backend.cfg.Kind,
		"read_only":    backend.cfg.ReadOnly,
	})
}

func (s *Server) handleWebGames(w http.ResponseWriter, r *http.Request) {
	if !allowRead(w, r) {
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	games, layout, warnings, err := s.loadGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	if games == nil {
		games = []catalog.Game{}
	}
	// The list endpoint stays small; raw meta.json is only returned by the
	// per-game detail endpoint.
	for i := range games {
		for j := range games[i].Units {
			games[i].Units[j].Meta = nil
		}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":       true,
		"count":    len(games),
		"games":    games,
		"layout":   layout,
		"warnings": warnings,
		"backend":  backend.cfg.ID,
	})
}

func (s *Server) handleWebGame(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		s.handleWebGameDetail(w, r)
	case http.MethodDelete:
		s.handleWebGameDelete(w, r)
	default:
		methodNotAllowed(w, "GET, HEAD, DELETE")
	}
}

func (s *Server) markBackendIndexDirty(backend *webBackendState) {
	if backend.cfg.Index != nil {
		backend.cfg.Index.MarkDirty()
	}
}

func (s *Server) ensureNewUnitPath(backend *webBackendState, target string) *storage.Error {
	entries, err := backend.cfg.Backend.List(target)
	if err == nil {
		if len(entries) > 0 {
			return &storage.Error{Status: 409, Code: "conflict", Message: "target directory already has content"}
		}
		return nil
	}
	if err.Status == http.StatusNotFound {
		return nil
	}
	if err.Status == http.StatusConflict {
		return &storage.Error{Status: 409, Code: "conflict", Message: "target path is not an empty directory"}
	}
	return err
}

func (s *Server) handleWebGameDetail(w http.ResponseWriter, r *http.Request) {
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	platform, sha, ok := webGameID(w, r)
	if !ok {
		return
	}
	game, layout, warnings, err := s.loadGame(backend, platform, sha)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	if game == nil {
		writeError(w, http.StatusNotFound, "not_found", "game not found")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":       true,
		"game":     game,
		"layout":   layout,
		"warnings": warnings,
		"backend":  backend.cfg.ID,
	})
}

func (s *Server) handleWebGameDelete(w http.ResponseWriter, r *http.Request) {
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden",
			"missing "+webCSRFHeader+": 1 header")
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	if backend.cfg.ReadOnly {
		writeError(w, http.StatusForbidden, "read_only", "backend is read-only")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	platform, sha, ok := webGameID(w, r)
	if !ok {
		return
	}
	game, _, _, err := s.loadGame(backend, platform, sha)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	if game == nil {
		writeError(w, http.StatusNotFound, "not_found", "game not found")
		return
	}
	record := trashRecord{
		GameName:  game.Game,
		Platform:  game.Platform,
		RomSHA256: game.RomSHA256,
		Reason:    "web_delete_game",
		Operator:  "web",
	}
	for _, unit := range game.Units {
		suffix := strings.TrimPrefix(unit.Path, game.Dir+"/")
		child := trashChildRecord{
			Path:       suffix,
			Kind:       unit.Kind,
			Scope:      unit.Scope,
			Version:    unit.Version,
			DeviceID:   unit.DeviceID,
			MetaSHA256: sha256Hex(unit.Meta),
			FileCount:  len(unit.Files),
			TotalBytes: unit.Bytes,
		}
		record.Children = append(record.Children, child)
		record.Verified = record.Verified || (len(unit.Meta) > 0 && len(unit.Files) > 0)
	}
	record.Verified = len(record.Children) > 0 && record.Verified
	trashed, removeErr := s.moveToTrashWithRecord(backend, game.Dir, record)
	if removeErr != nil {
		writeStoreError(w, removeErr)
		return
	}
	s.markBackendIndexDirty(backend)
	if s.logger != nil {
		s.logger.Printf("web: trashed game %s -> %s backend=%s remote=%s",
			game.Dir, trashed, backend.cfg.ID, r.RemoteAddr)
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"removed": game.Dir,
		"trashed": trashed,
		"backend": backend.cfg.ID,
	})
}

func (s *Server) handleWebUnit(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodDelete {
		methodNotAllowed(w, "DELETE")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden",
			"missing "+webCSRFHeader+": 1 header")
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	if backend.cfg.ReadOnly {
		writeError(w, http.StatusForbidden, "read_only", "backend is read-only")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	platform, sha, ok := webGameID(w, r)
	if !ok {
		return
	}
	unitKind := strings.TrimSpace(r.URL.Query().Get("unit"))
	scope := strings.TrimSpace(r.URL.Query().Get("scope"))
	if unitKind == "" || len(unitKind) > 64 || len(scope) > 200 {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid unit or scope")
		return
	}
	game, _, _, err := s.loadGame(backend, platform, sha)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	if game == nil {
		writeError(w, http.StatusNotFound, "not_found", "game not found")
		return
	}
	var target *catalog.Unit
	for i := range game.Units {
		unit := &game.Units[i]
		if unit.Kind == unitKind && unit.Scope == scope {
			target = unit
			break
		}
	}
	if target == nil {
		writeError(w, http.StatusNotFound, "not_found", "unit not found")
		return
	}
	// An unscoped state directory can be the parent of newer scoped lanes
	// (scope=none legacy layout). Deleting the parent tree would also remove
	// those child units, so refuse and let the operator delete the children
	// first (or use the whole-game delete explicitly).
	for i := range game.Units {
		other := &game.Units[i]
		if other.Path != target.Path && strings.HasPrefix(other.Path, target.Path+"/") {
			writeError(w, http.StatusConflict, "conflict",
				"unit contains other units; delete them separately")
			return
		}
	}
	// The path comes from the catalog, but still refuse anything that is not a
	// strict child of the game directory: the whole-game delete has its own
	// endpoint and must not be reachable through a malformed unit record.
	if target.Path == "" || target.Path == game.Dir ||
		!strings.HasPrefix(target.Path, game.Dir+"/") {
		writeError(w, http.StatusInternalServerError, "io", "unit path is outside the game directory")
		return
	}
	record := trashRecord{
		GameName:   game.Game,
		Platform:   game.Platform,
		RomSHA256:  game.RomSHA256,
		Unit:       target.Kind,
		Scope:      target.Scope,
		Version:    target.Version,
		DeviceID:   target.DeviceID,
		FileCount:  len(target.Files),
		TotalBytes: target.Bytes,
		Reason:     "web_delete_unit",
		Operator:   "web",
		MetaSHA256: sha256Hex(target.Meta),
		Verified:   len(target.Meta) > 0 && len(target.Files) > 0,
	}
	trashed, removeErr := s.moveToTrashWithRecord(backend, target.Path, record)
	if removeErr != nil {
		writeStoreError(w, removeErr)
		return
	}
	s.markBackendIndexDirty(backend)
	if s.logger != nil {
		s.logger.Printf("web: trashed unit backend=%s kind=%s scope=%q path=%s -> %s remote=%s",
			backend.cfg.ID, target.Kind, target.Scope, target.Path, trashed, r.RemoteAddr)
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"removed": target.Path,
		"trashed": trashed,
		"unit":    target.Kind,
		"scope":   target.Scope,
		"backend": backend.cfg.ID,
	})
}

func (s *Server) handleWebPreview(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	rel := strings.TrimSpace(r.URL.Query().Get("path"))
	if rel == "" {
		writeError(w, http.StatusBadRequest, "bad_path", "path is required")
		return
	}
	contentType := imageContentType(rel)
	if contentType == "" {
		writeError(w, http.StatusUnsupportedMediaType, "unsupported",
			"only image previews are supported")
		return
	}
	data, getErr := backend.cfg.Backend.Get(rel)
	if getErr != nil {
		writeStoreError(w, getErr)
		return
	}
	setWebHeaders(w)
	w.Header().Set("Content-Type", contentType)
	w.Header().Set("Content-Disposition", "inline")
	w.Header().Set("Content-Length", strconv.Itoa(len(data)))
	w.Header().Set("Cache-Control", "private, no-store")
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		_, _ = w.Write(data)
	}
}

func imageContentType(rel string) string {
	switch strings.ToLower(path.Ext(rel)) {
	case ".png":
		return "image/png"
	case ".jpg", ".jpeg":
		return "image/jpeg"
	case ".webp":
		return "image/webp"
	case ".gif":
		return "image/gif"
	default:
		return ""
	}
}

func (s *Server) handleWebDownload(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	rel := strings.TrimSpace(r.URL.Query().Get("path"))
	if rel == "" {
		writeError(w, http.StatusBadRequest, "bad_path", "path is required")
		return
	}
	data, getErr := backend.cfg.Backend.Get(rel)
	if getErr != nil {
		writeStoreError(w, getErr)
		return
	}
	name := path.Base(rel)
	disposition := mime.FormatMediaType("attachment", map[string]string{"filename": name})
	if disposition == "" {
		disposition = "attachment"
	}
	w.Header().Set("Content-Type", "application/octet-stream")
	w.Header().Set("Content-Disposition", disposition)
	w.Header().Set("Content-Length", strconv.Itoa(len(data)))
	w.Header().Set("Cache-Control", "private, no-store")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		_, _ = w.Write(data)
	}
}

func allowRead(w http.ResponseWriter, r *http.Request) bool {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return false
	}
	return true
}

func webGameID(w http.ResponseWriter, r *http.Request) (string, string, bool) {
	platform := strings.TrimSpace(r.URL.Query().Get("platform"))
	sha := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("sha")))
	if !catalog.ValidPlatform(platform) {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid platform")
		return "", "", false
	}
	if !catalog.IsSHA(sha) {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid sha256")
		return "", "", false
	}
	return platform, sha, true
}

func setWebHeaders(w http.ResponseWriter) {
	w.Header().Set("Content-Security-Policy", webCSP)
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.Header().Set("X-Frame-Options", "DENY")
	w.Header().Set("Referrer-Policy", "no-referrer")
	w.Header().Set("Permissions-Policy", "camera=(), microphone=(), geolocation=()")
}
