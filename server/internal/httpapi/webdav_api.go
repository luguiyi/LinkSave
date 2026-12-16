package httpapi

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	linkswebdav "github.com/luguiyi/linksave-server/internal/webdav"
)

type webDAVForm struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	URL            string `json:"url"`
	Username       string `json:"username"`
	Password       string `json:"password"`
	PasswordEnv    string `json:"password_env"`
	ReadOnly       bool   `json:"read_only"`
	TimeoutSeconds int    `json:"timeout_seconds"`
	Index          string `json:"index"`
}

type webDAVFile struct {
	Libraries []webDAVFileEntry `json:"libraries"`
}

type webDAVFileEntry struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	Kind           string `json:"kind"`
	URL            string `json:"url"`
	Username       string `json:"username,omitempty"`
	Password       string `json:"password,omitempty"`
	PasswordEnv    string `json:"password_env,omitempty"`
	Index          string `json:"index,omitempty"`
	ReadOnly       bool   `json:"read_only"`
	TimeoutSeconds int    `json:"timeout_seconds,omitempty"`
	// S3-compatible object storage fields (omitted for WebDAV entries).
	Endpoint     string `json:"endpoint,omitempty"`
	Region       string `json:"region,omitempty"`
	Bucket       string `json:"bucket,omitempty"`
	Prefix       string `json:"prefix,omitempty"`
	AccessKey    string `json:"access_key,omitempty"`
	SecretKey    string `json:"secret_key,omitempty"`
	SecretKeyEnv string `json:"secret_key_env,omitempty"`
	PathStyle    string `json:"path_style,omitempty"`
}

func (s *Server) webDAVStates() []*webBackendState {
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	states := make([]*webBackendState, 0)
	for _, id := range s.webOrder {
		if state := s.webBackends[id]; state != nil && state.cfg.Kind == "webdav" {
			states = append(states, state)
		}
	}
	return states
}

func (s *Server) webDAVPayload(state *webBackendState) map[string]any {
	passwordSource := "none"
	switch {
	case state.cfg.PasswordEnv != "":
		passwordSource = "env"
	case state.cfg.Password != "":
		passwordSource = "config"
	}
	return map[string]any{
		"id":              state.cfg.ID,
		"name":            state.cfg.Name,
		"url":             state.cfg.URL,
		"username":        state.cfg.Username,
		"read_only":       state.cfg.ReadOnly,
		"timeout_seconds": state.cfg.TimeoutSeconds,
		"index":           state.cfg.IndexConfig,
		"has_password":    passwordSource != "none",
		"password_source": passwordSource,
		"status":          "configured",
		"editable":        true,
	}
}

// managedEntries serializes every managed (WebDAV + S3) connection in display
// order. WebDAV-only handlers use it as the full-document replacement so an
// edit to one kind never drops connections of the other kind.
func (s *Server) managedEntries() []webDAVFileEntry {
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	entries := make([]webDAVFileEntry, 0)
	for _, id := range s.webOrder {
		state := s.webBackends[id]
		if state == nil {
			continue
		}
		switch state.cfg.Kind {
		case "webdav":
			entry := webDAVFileEntry{
				ID:             state.cfg.ID,
				Name:           state.cfg.Name,
				Kind:           "webdav",
				URL:            state.cfg.URL,
				Username:       state.cfg.Username,
				Password:       state.cfg.Password,
				PasswordEnv:    state.cfg.PasswordEnv,
				Index:          state.cfg.IndexConfig,
				ReadOnly:       state.cfg.ReadOnly,
				TimeoutSeconds: state.cfg.TimeoutSeconds,
			}
			if entry.PasswordEnv != "" {
				entry.Password = ""
			}
			entries = append(entries, entry)
		case "s3":
			entry := webDAVFileEntry{
				ID:             state.cfg.ID,
				Name:           state.cfg.Name,
				Kind:           "s3",
				Endpoint:       state.cfg.Endpoint,
				Region:         state.cfg.Region,
				Bucket:         state.cfg.Bucket,
				Prefix:         state.cfg.Prefix,
				AccessKey:      state.cfg.AccessKey,
				SecretKey:      state.cfg.SecretKey,
				SecretKeyEnv:   state.cfg.SecretKeyEnv,
				PathStyle:      state.cfg.PathStyle,
				Index:          state.cfg.IndexConfig,
				ReadOnly:       state.cfg.ReadOnly,
				TimeoutSeconds: state.cfg.TimeoutSeconds,
			}
			if entry.SecretKeyEnv != "" {
				entry.SecretKey = ""
			}
			entries = append(entries, entry)
		}
	}
	return entries
}

func (s *Server) saveLibraryEntries(entries []webDAVFileEntry) error {
	path := strings.TrimSpace(s.librariesPath)
	if path == "" {
		return errors.New("managed library config path is not configured")
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return fmt.Errorf("create libraries config directory: %w", err)
	}
	payload, err := json.MarshalIndent(webDAVFile{Libraries: entries}, "", "  ")
	if err != nil {
		return err
	}
	payload = append(payload, '\n')
	tmp, err := os.CreateTemp(filepath.Dir(path), ".libraries-*.tmp")
	if err != nil {
		return fmt.Errorf("create libraries config temp file: %w", err)
	}
	tmpName := tmp.Name()
	cleanup := func() {
		_ = tmp.Close()
		_ = os.Remove(tmpName)
	}
	if err := tmp.Chmod(0o600); err != nil {
		cleanup()
		return fmt.Errorf("restrict libraries config permissions: %w", err)
	}
	if _, err := tmp.Write(payload); err != nil {
		cleanup()
		return fmt.Errorf("write libraries config: %w", err)
	}
	if err := tmp.Close(); err != nil {
		_ = os.Remove(tmpName)
		return fmt.Errorf("close libraries config: %w", err)
	}
	// Windows cannot rename over an existing file. Remove the old file only
	// after the complete temporary file is ready.
	if err := os.Rename(tmpName, path); err != nil {
		_ = os.Remove(path)
		if err := os.Rename(tmpName, path); err != nil {
			_ = os.Remove(tmpName)
			return fmt.Errorf("replace libraries config: %w", err)
		}
	}
	return nil
}

func validWebDAVID(id string) bool {
	if id == "" || id == "local" || strings.HasPrefix(id, "user-") {
		return false
	}
	if len(id) > 64 {
		return false
	}
	for _, r := range id {
		switch {
		case r >= 'a' && r <= 'z':
		case r >= 'A' && r <= 'Z':
		case r >= '0' && r <= '9':
		case r == '-', r == '_', r == '.':
		default:
			return false
		}
	}
	return id != "." && id != ".."
}

func webDAVSlug(value string) string {
	var b strings.Builder
	lastDash := false
	for _, r := range strings.ToLower(value) {
		switch {
		case r >= 'a' && r <= 'z', r >= '0' && r <= '9':
			b.WriteRune(r)
			lastDash = false
		case r == '-', r == '_', r == '.':
			if !lastDash && b.Len() > 0 {
				b.WriteByte('-')
				lastDash = true
			}
		default:
			if !lastDash && b.Len() > 0 {
				b.WriteByte('-')
				lastDash = true
			}
		}
	}
	result := strings.Trim(b.String(), "-.")
	if result == "" {
		return "webdav"
	}
	if len(result) > 48 {
		result = result[:48]
	}
	return result
}

func (s *Server) uniqueWebDAVID(requested, name, rawURL string) (string, error) {
	id := strings.TrimSpace(requested)
	if id != "" {
		if !validWebDAVID(id) {
			return "", errors.New("invalid library id")
		}
		s.webMu.RLock()
		_, exists := s.webBackends[id]
		s.webMu.RUnlock()
		if exists {
			return "", errors.New("library id already exists")
		}
		return id, nil
	}
	base := webDAVSlug(name)
	if base == "local" || strings.HasPrefix(base, "user-") {
		base = "webdav-" + base
	}
	if base == "" {
		base = webDAVSlug(rawURL)
	}
	if base == "" || base == "local" || strings.HasPrefix(base, "user-") {
		base = "webdav"
	}
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	for suffix := 0; ; suffix++ {
		candidate := base
		if suffix > 0 {
			candidate = fmt.Sprintf("%s-%d", base, suffix+1)
		}
		if _, exists := s.webBackends[candidate]; !exists {
			return candidate, nil
		}
	}
}

func webDAVResolvedPassword(cfg WebBackendConfig) string {
	if cfg.PasswordEnv != "" {
		return os.Getenv(cfg.PasswordEnv)
	}
	return cfg.Password
}

func (s *Server) buildWebDAVState(cfg WebBackendConfig) (*webBackendState, error) {
	resolvedPassword := webDAVResolvedPassword(cfg)
	timeout := time.Duration(cfg.TimeoutSeconds) * time.Second
	backend, err := linkswebdav.New(linkswebdav.Config{
		URL:      cfg.URL,
		Username: cfg.Username,
		Password: resolvedPassword,
		Timeout:  timeout,
		MaxBody:  s.store.MaxBody(),
	})
	if err != nil {
		return nil, err
	}
	cfg.Kind = "webdav"
	cfg.AdminOnly = true
	cfg.Owner = ""
	cfg.Index = nil
	cfg.Backend = nil
	cfg.IndexPath = ""
	indexConfig := strings.TrimSpace(cfg.IndexConfig)
	indexPath := ""
	switch {
	case strings.EqualFold(indexConfig, "off"):
		// no index
	case indexConfig != "":
		indexPath = indexConfig
	case s.webDAVIndexDir != "":
		indexPath = filepath.Join(s.webDAVIndexDir, "linksave-server-"+safeIndexName(cfg.ID)+".sqlite")
	}
	var indexErr error
	var index *indexdb.Index
	if indexPath != "" {
		opened, openErr := indexdb.Open(indexPath, backend, indexdb.Options{Logger: s.logger})
		if openErr != nil {
			indexErr = openErr
		} else {
			index = opened
			s.ownedMu.Lock()
			s.ownedIndexes = append(s.ownedIndexes, index)
			s.ownedMu.Unlock()
		}
	}
	if indexErr != nil {
		return nil, indexErr
	}
	cfg.Index = index
	cfg.Backend = backend
	cfg.IndexConfig = indexConfig
	cfg.IndexPath = indexPath
	return &webBackendState{
		cfg:     cfg,
		catalog: catalog.New(backend),
	}, nil
}

func (s *Server) handleWebDAVConnections(w http.ResponseWriter, r *http.Request) {
	if s.librariesPath == "" {
		writeError(w, http.StatusInternalServerError, "libraries_not_configured", "managed WebDAV config is not configured")
		return
	}
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		states := s.webDAVStates()
		result := make([]map[string]any, 0, len(states))
		for _, state := range states {
			result = append(result, s.webDAVPayload(state))
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":          true,
			"libraries":   result,
			"config_path": s.librariesPath,
		})
	case http.MethodPost:
		if r.Header.Get(webCSRFHeader) != "1" {
			writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
			return
		}
		s.createWebDAVConnection(w, r)
	default:
		methodNotAllowed(w, "GET, HEAD, POST")
	}
}

func (s *Server) handleWebDAVConnection(w http.ResponseWriter, r *http.Request) {
	if s.librariesPath == "" {
		writeError(w, http.StatusInternalServerError, "libraries_not_configured", "managed WebDAV config is not configured")
		return
	}
	raw := strings.Trim(strings.TrimPrefix(r.URL.Path, "/v1/web/webdav/"), "/")
	parts := strings.Split(raw, "/")
	if len(parts) == 0 || parts[0] == "" || len(parts) > 2 {
		writeError(w, http.StatusNotFound, "not_found", "WebDAV library not found")
		return
	}
	id := parts[0]
	action := ""
	if len(parts) == 2 {
		if parts[1] != "test" {
			writeError(w, http.StatusNotFound, "not_found", "WebDAV library action not found")
			return
		}
		action = parts[1]
	}
	if action == "test" {
		if r.Method != http.MethodPost {
			methodNotAllowed(w, "POST")
			return
		}
		if r.Header.Get(webCSRFHeader) != "1" {
			writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
			return
		}
		state, ok := s.webDAVState(id)
		if !ok {
			writeError(w, http.StatusNotFound, "not_found", "WebDAV library not found")
			return
		}
		s.testWebDAVConnection(w, state)
		return
	}
	if r.Method != http.MethodPatch && r.Method != http.MethodDelete {
		methodNotAllowed(w, "PATCH, DELETE")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
		return
	}
	state, ok := s.webDAVState(id)
	if !ok {
		writeError(w, http.StatusNotFound, "not_found", "WebDAV library not found")
		return
	}
	if r.Method == http.MethodDelete {
		s.deleteWebDAVConnection(w, state)
		return
	}
	s.updateWebDAVConnection(w, r, state)
}

// testWebDAVConnection performs a lightweight PROPFIND on the configured
// collection root. It verifies URL/TLS/auth without scanning the whole library
// or touching the persisted configuration.
func (s *Server) testWebDAVConnection(w http.ResponseWriter, state *webBackendState) {
	cfg := state.cfg
	backend, err := linkswebdav.New(linkswebdav.Config{
		URL:      cfg.URL,
		Username: cfg.Username,
		Password: webDAVResolvedPassword(cfg),
		Timeout:  time.Duration(cfg.TimeoutSeconds) * time.Second,
		MaxBody:  s.store.MaxBody(),
	})
	if err != nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":     false,
			"status": "error",
			"detail": err.Error(),
		})
		return
	}
	entries, storageErr := backend.List("")
	if storageErr != nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":     false,
			"status": "error",
			"detail": storageErr.Error(),
		})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"status":  "online",
		"message": "连接成功",
		"entries": len(entries),
	})
}

func (s *Server) webDAVState(id string) (*webBackendState, bool) {
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	state := s.webBackends[id]
	if state == nil || state.cfg.Kind != "webdav" {
		return nil, false
	}
	return state, true
}

func (s *Server) normalizeWebDAVForm(form webDAVForm, existing *WebBackendConfig) (WebBackendConfig, error) {
	var cfg WebBackendConfig
	if existing != nil {
		cfg = *existing
	}
	if strings.TrimSpace(form.Name) != "" {
		cfg.Name = strings.TrimSpace(form.Name)
	}
	if strings.TrimSpace(form.URL) != "" {
		cfg.URL = strings.TrimSpace(form.URL)
	}
	cfg.Username = form.Username
	if form.Password != "" {
		cfg.Password = form.Password
		cfg.PasswordEnv = ""
	} else if form.PasswordEnv != "" {
		cfg.PasswordEnv = strings.TrimSpace(form.PasswordEnv)
		cfg.Password = ""
	}
	cfg.ReadOnly = form.ReadOnly
	if form.TimeoutSeconds > 0 {
		cfg.TimeoutSeconds = form.TimeoutSeconds
	}
	if cfg.TimeoutSeconds <= 0 {
		cfg.TimeoutSeconds = 30
	}
	if strings.TrimSpace(form.Index) != "" {
		cfg.IndexConfig = strings.TrimSpace(form.Index)
	}
	if cfg.Kind == "" {
		cfg.Kind = "webdav"
	}
	if strings.TrimSpace(cfg.Name) == "" {
		cfg.Name = cfg.ID
	}
	if strings.TrimSpace(cfg.URL) == "" {
		return cfg, errors.New("WebDAV URL is required")
	}
	return cfg, nil
}

func (s *Server) createWebDAVConnection(w http.ResponseWriter, r *http.Request) {
	s.webDAVOpMu.Lock()
	defer s.webDAVOpMu.Unlock()
	defer r.Body.Close()
	var form webDAVForm
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	id, err := s.uniqueWebDAVID(form.ID, form.Name, form.URL)
	if err != nil {
		writeError(w, http.StatusConflict, "conflict", err.Error())
		return
	}
	form.ID = id
	cfg, err := s.normalizeWebDAVForm(form, nil)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	cfg.ID = id
	cfg.Name = strings.TrimSpace(cfg.Name)
	if cfg.Name == "" {
		cfg.Name = id
	}
	cfg.Kind = "webdav"
	state, err := s.buildWebDAVState(cfg)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	entries := append(s.managedEntries(), webDAVFileEntry{
		ID:             state.cfg.ID,
		Name:           state.cfg.Name,
		Kind:           "webdav",
		URL:            state.cfg.URL,
		Username:       state.cfg.Username,
		Password:       state.cfg.Password,
		PasswordEnv:    state.cfg.PasswordEnv,
		Index:          state.cfg.IndexConfig,
		ReadOnly:       state.cfg.ReadOnly,
		TimeoutSeconds: state.cfg.TimeoutSeconds,
	})
	if err := s.saveLibraryEntries(entries); err != nil {
		s.closeOwnedIndex(state.cfg.Index)
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	s.webMu.Lock()
	s.webBackends[id] = state
	s.webOrder = append(s.webOrder, id)
	s.webMu.Unlock()
	writeJSON(w, http.StatusCreated, map[string]any{
		"ok":      true,
		"library": s.webDAVPayload(state),
	})
}

func (s *Server) updateWebDAVConnection(w http.ResponseWriter, r *http.Request, old *webBackendState) {
	s.webDAVOpMu.Lock()
	defer s.webDAVOpMu.Unlock()
	defer r.Body.Close()
	var form webDAVForm
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	cfg, err := s.normalizeWebDAVForm(form, &old.cfg)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	cfg.ID = old.cfg.ID
	if cfg.Name == "" {
		cfg.Name = cfg.ID
	}
	// If only metadata changed, preserve the old index unless the form
	// explicitly requests a different index.
	if strings.TrimSpace(form.Index) == "" {
		cfg.IndexConfig = old.cfg.IndexConfig
	}
	state, err := s.buildWebDAVState(cfg)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	entries := make([]webDAVFileEntry, 0, len(s.managedEntries()))
	for _, entry := range s.managedEntries() {
		if entry.ID == old.cfg.ID {
			continue
		}
		entries = append(entries, entry)
	}
	entries = append(entries, webDAVFileEntry{
		ID:             state.cfg.ID,
		Name:           state.cfg.Name,
		Kind:           "webdav",
		URL:            state.cfg.URL,
		Username:       state.cfg.Username,
		Password:       state.cfg.Password,
		PasswordEnv:    state.cfg.PasswordEnv,
		Index:          state.cfg.IndexConfig,
		ReadOnly:       state.cfg.ReadOnly,
		TimeoutSeconds: state.cfg.TimeoutSeconds,
	})
	if err := s.saveLibraryEntries(entries); err != nil {
		s.closeOwnedIndex(state.cfg.Index)
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	s.webMu.Lock()
	s.webBackends[old.cfg.ID] = state
	s.webMu.Unlock()
	s.closeOwnedIndex(old.cfg.Index)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"library": s.webDAVPayload(state),
	})
}

func (s *Server) deleteWebDAVConnection(w http.ResponseWriter, state *webBackendState) {
	s.webDAVOpMu.Lock()
	defer s.webDAVOpMu.Unlock()
	entries := make([]webDAVFileEntry, 0, len(s.managedEntries()))
	for _, entry := range s.managedEntries() {
		if entry.ID != state.cfg.ID {
			entries = append(entries, entry)
		}
	}
	if err := s.saveLibraryEntries(entries); err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	s.webMu.Lock()
	delete(s.webBackends, state.cfg.ID)
	for index, id := range s.webOrder {
		if id == state.cfg.ID {
			s.webOrder = append(s.webOrder[:index], s.webOrder[index+1:]...)
			break
		}
	}
	s.webMu.Unlock()
	s.closeOwnedIndex(state.cfg.Index)
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) closeOwnedIndex(index *indexdb.Index) {
	if index == nil {
		return
	}
	s.ownedMu.Lock()
	found := false
	for i, owned := range s.ownedIndexes {
		if owned == index {
			found = true
			s.ownedIndexes = append(s.ownedIndexes[:i], s.ownedIndexes[i+1:]...)
			break
		}
	}
	s.ownedMu.Unlock()
	if found {
		_ = index.Close()
	}
}
