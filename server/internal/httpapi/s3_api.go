package httpapi

import (
	"context"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	linkss3 "github.com/luguiyi/linksave-server/internal/s3"
)

type webS3Form struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	Endpoint       string `json:"endpoint"`
	Region         string `json:"region"`
	Bucket         string `json:"bucket"`
	Prefix         string `json:"prefix"`
	AccessKey      string `json:"access_key"`
	SecretKey      string `json:"secret_key"`
	SecretKeyEnv   string `json:"secret_key_env"`
	PathStyle      string `json:"path_style"`
	ReadOnly       bool   `json:"read_only"`
	TimeoutSeconds int    `json:"timeout_seconds"`
	Index          string `json:"index"`
}

func (s *Server) webS3States() []*webBackendState {
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	states := make([]*webBackendState, 0)
	for _, id := range s.webOrder {
		if state := s.webBackends[id]; state != nil && state.cfg.Kind == "s3" {
			states = append(states, state)
		}
	}
	return states
}

func (s *Server) webS3Payload(state *webBackendState) map[string]any {
	secretSource := "none"
	hasSecret := false
	switch {
	case state.cfg.SecretKeyEnv != "":
		secretSource = "env"
		hasSecret = os.Getenv(state.cfg.SecretKeyEnv) != ""
	case state.cfg.SecretKey != "":
		secretSource = "config"
		hasSecret = true
	}
	pathStyle := strings.TrimSpace(state.cfg.PathStyle)
	if pathStyle == "" {
		pathStyle = "auto"
	}
	prefix := state.cfg.Prefix
	if prefix != "" && !strings.HasPrefix(prefix, "/") {
		prefix = "/" + prefix
	}
	return map[string]any{
		"id":                state.cfg.ID,
		"name":              state.cfg.Name,
		"kind":              "s3",
		"endpoint":          state.cfg.Endpoint,
		"region":            state.cfg.Region,
		"bucket":            state.cfg.Bucket,
		"prefix":            prefix,
		"access_key":        state.cfg.AccessKey,
		"path_style":        pathStyle,
		"read_only":         state.cfg.ReadOnly,
		"timeout_seconds":   state.cfg.TimeoutSeconds,
		"index":             state.cfg.IndexConfig,
		"has_secret_key":    hasSecret,
		"secret_key_source": secretSource,
		"secret_key_env":    state.cfg.SecretKeyEnv,
		"status":            "configured",
		"editable":          true,
	}
}

func (s *Server) webS3Entry(state *webBackendState) webDAVFileEntry {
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
	return entry
}

func s3ResolvedSecret(cfg WebBackendConfig) string {
	if env := strings.TrimSpace(cfg.SecretKeyEnv); env != "" {
		if value := os.Getenv(env); value != "" {
			return value
		}
	}
	return cfg.SecretKey
}

func (s *Server) buildS3State(cfg WebBackendConfig) (*webBackendState, error) {
	secret := s3ResolvedSecret(cfg)
	if strings.TrimSpace(secret) == "" {
		if strings.TrimSpace(cfg.SecretKeyEnv) != "" {
			return nil, errors.New("s3 secret_key is required (secret_key_env is not set and secret_key is empty)")
		}
		return nil, errors.New("s3 secret_key is required")
	}
	pathStyle := strings.ToLower(strings.TrimSpace(cfg.PathStyle))
	if pathStyle == "" {
		pathStyle = "auto"
	}
	timeout := time.Duration(cfg.TimeoutSeconds) * time.Second
	if timeout <= 0 {
		timeout = 30 * time.Second
	}
	backend, err := linkss3.New(linkss3.Config{
		Endpoint:  cfg.Endpoint,
		Region:    cfg.Region,
		Bucket:    cfg.Bucket,
		Prefix:    cfg.Prefix,
		AccessKey: cfg.AccessKey,
		SecretKey: secret,
		PathStyle: pathStyle,
		Timeout:   timeout,
		MaxBody:   s.store.MaxBody(),
	})
	if err != nil {
		return nil, err
	}
	cfg.Kind = "s3"
	cfg.AdminOnly = true
	cfg.Owner = ""
	cfg.Index = nil
	cfg.Backend = nil
	cfg.IndexPath = ""
	cfg.Endpoint = backend.Endpoint()
	cfg.Region = backend.Region()
	cfg.Bucket = backend.Bucket()
	cfg.Prefix = backend.Prefix()
	cfg.PathStyle = pathStyle
	cfg.SecretKeyEnv = strings.TrimSpace(cfg.SecretKeyEnv)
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
	if indexPath != "" {
		opened, openErr := indexdb.Open(indexPath, backend, indexdb.Options{Logger: s.logger})
		if openErr != nil {
			return nil, openErr
		}
		s.ownedMu.Lock()
		s.ownedIndexes = append(s.ownedIndexes, opened)
		s.ownedMu.Unlock()
		cfg.Index = opened
	}
	cfg.Backend = backend
	cfg.IndexConfig = indexConfig
	cfg.IndexPath = indexPath
	return &webBackendState{
		cfg:     cfg,
		catalog: catalog.New(backend),
	}, nil
}

func (s *Server) handleS3Connections(w http.ResponseWriter, r *http.Request) {
	if s.librariesPath == "" {
		writeError(w, http.StatusInternalServerError, "libraries_not_configured", "managed library config is not configured")
		return
	}
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		states := s.webS3States()
		result := make([]map[string]any, 0, len(states))
		for _, state := range states {
			result = append(result, s.webS3Payload(state))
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
		s.createS3Connection(w, r)
	default:
		methodNotAllowed(w, "GET, HEAD, POST")
	}
}

func (s *Server) handleS3Connection(w http.ResponseWriter, r *http.Request) {
	if s.librariesPath == "" {
		writeError(w, http.StatusInternalServerError, "libraries_not_configured", "managed library config is not configured")
		return
	}
	raw := strings.Trim(strings.TrimPrefix(r.URL.Path, "/v1/web/s3/"), "/")
	parts := strings.Split(raw, "/")
	if len(parts) == 0 || parts[0] == "" || len(parts) > 2 {
		writeError(w, http.StatusNotFound, "not_found", "S3 library not found")
		return
	}
	id := parts[0]
	action := ""
	if len(parts) == 2 {
		if parts[1] != "test" {
			writeError(w, http.StatusNotFound, "not_found", "S3 library action not found")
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
		state, ok := s.webS3State(id)
		if !ok {
			writeError(w, http.StatusNotFound, "not_found", "S3 library not found")
			return
		}
		s.testS3Connection(w, state)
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
	state, ok := s.webS3State(id)
	if !ok {
		writeError(w, http.StatusNotFound, "not_found", "S3 library not found")
		return
	}
	if r.Method == http.MethodDelete {
		s.deleteS3Connection(w, state)
		return
	}
	s.updateS3Connection(w, r, state)
}

func (s *Server) testS3Connection(w http.ResponseWriter, state *webBackendState) {
	cfg := state.cfg
	pathStyle := strings.ToLower(strings.TrimSpace(cfg.PathStyle))
	if pathStyle == "" {
		pathStyle = "auto"
	}
	backend, err := linkss3.New(linkss3.Config{
		Endpoint:  cfg.Endpoint,
		Region:    cfg.Region,
		Bucket:    cfg.Bucket,
		Prefix:    cfg.Prefix,
		AccessKey: cfg.AccessKey,
		SecretKey: s3ResolvedSecret(cfg),
		PathStyle: pathStyle,
		Timeout:   time.Duration(cfg.TimeoutSeconds) * time.Second,
		MaxBody:   s.store.MaxBody(),
	})
	if err != nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":     false,
			"status": "error",
			"detail": err.Error(),
		})
		return
	}
	if storageErr := backend.HeadBucket(context.Background()); storageErr != nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":     false,
			"status": "error",
			"detail": storageErr.Message,
		})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"status":  "online",
		"message": "连接成功",
	})
}

func (s *Server) webS3State(id string) (*webBackendState, bool) {
	s.webMu.RLock()
	defer s.webMu.RUnlock()
	state := s.webBackends[id]
	if state == nil || state.cfg.Kind != "s3" {
		return nil, false
	}
	return state, true
}

func (s *Server) normalizeS3Form(form webS3Form, existing *WebBackendConfig) (WebBackendConfig, error) {
	var cfg WebBackendConfig
	if existing != nil {
		cfg = *existing
	}
	if strings.TrimSpace(form.Name) != "" {
		cfg.Name = strings.TrimSpace(form.Name)
	}
	if strings.TrimSpace(form.Endpoint) != "" {
		cfg.Endpoint = strings.TrimSpace(form.Endpoint)
	}
	if strings.TrimSpace(form.Region) != "" {
		cfg.Region = strings.TrimSpace(form.Region)
	}
	if strings.TrimSpace(form.Bucket) != "" {
		cfg.Bucket = strings.TrimSpace(form.Bucket)
	}
	cfg.Prefix = strings.TrimSpace(form.Prefix)
	cfg.AccessKey = strings.TrimSpace(form.AccessKey)
	if form.SecretKey != "" {
		cfg.SecretKey = form.SecretKey
		cfg.SecretKeyEnv = ""
	} else if strings.TrimSpace(form.SecretKeyEnv) != "" {
		cfg.SecretKeyEnv = strings.TrimSpace(form.SecretKeyEnv)
		cfg.SecretKey = ""
	}
	pathStyle := strings.ToLower(strings.TrimSpace(form.PathStyle))
	if pathStyle == "" {
		pathStyle = "auto"
	}
	if pathStyle != "auto" && pathStyle != "on" && pathStyle != "off" {
		return cfg, errors.New("s3 path_style must be one of auto, on, off")
	}
	cfg.PathStyle = pathStyle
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
	cfg.Kind = "s3"
	if strings.TrimSpace(cfg.Name) == "" {
		cfg.Name = cfg.ID
	}
	switch {
	case strings.TrimSpace(cfg.Endpoint) == "":
		return cfg, errors.New("S3 endpoint is required")
	case strings.TrimSpace(cfg.Region) == "":
		return cfg, errors.New("S3 region is required")
	case strings.TrimSpace(cfg.Bucket) == "":
		return cfg, errors.New("S3 bucket is required")
	case strings.TrimSpace(cfg.AccessKey) == "":
		return cfg, errors.New("S3 access_key is required")
	case s3ResolvedSecret(cfg) == "":
		return cfg, errors.New("S3 secret_key is required")
	}
	return cfg, nil
}

func (s *Server) createS3Connection(w http.ResponseWriter, r *http.Request) {
	s.webDAVOpMu.Lock()
	defer s.webDAVOpMu.Unlock()
	defer r.Body.Close()
	var form webS3Form
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	id, err := s.uniqueWebDAVID(form.ID, form.Name, form.Endpoint)
	if err != nil {
		writeError(w, http.StatusConflict, "conflict", err.Error())
		return
	}
	form.ID = id
	cfg, err := s.normalizeS3Form(form, nil)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	cfg.ID = id
	if strings.TrimSpace(cfg.Name) == "" {
		cfg.Name = id
	}
	state, err := s.buildS3State(cfg)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	entries := append(s.managedEntries(), s.webS3Entry(state))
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
		"library": s.webS3Payload(state),
	})
}

func (s *Server) updateS3Connection(w http.ResponseWriter, r *http.Request, old *webBackendState) {
	s.webDAVOpMu.Lock()
	defer s.webDAVOpMu.Unlock()
	defer r.Body.Close()
	var form webS3Form
	if err := decodeJSONBody(r, &form, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	cfg, err := s.normalizeS3Form(form, &old.cfg)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	cfg.ID = old.cfg.ID
	if cfg.Name == "" {
		cfg.Name = cfg.ID
	}
	if strings.TrimSpace(form.Index) == "" {
		cfg.IndexConfig = old.cfg.IndexConfig
	}
	state, err := s.buildS3State(cfg)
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
	entries = append(entries, s.webS3Entry(state))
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
		"library": s.webS3Payload(state),
	})
}

func (s *Server) deleteS3Connection(w http.ResponseWriter, state *webBackendState) {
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
