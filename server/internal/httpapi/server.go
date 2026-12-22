// Package httpapi exposes the linksave-server HTTP backend API v1.
package httpapi

import (
	"encoding/json"
	"errors"
	"io"
	"log"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"
	"sync"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
)

// Version is the server's own version; it is independent of LinkSave's CLI
// protocol and cloud layout versions. Release builds override it with
// -ldflags "-X .../internal/httpapi.Version=<version>".
var Version = "0.3.10"

// WebBackend is the read/write storage surface used by the web console. The
// local filesystem store and the WebDAV client both implement it.
type WebBackend interface {
	catalog.Source
	Root() string
	MaxBody() int64
	Put(rel string, data []byte) (created bool, e *storage.Error)
	Mkdir(rel string) (created bool, e *storage.Error)
	Move(from, to string, overwrite bool) (moved bool, e *storage.Error)
	MoveTree(from, to string, overwrite bool) (moved bool, e *storage.Error)
	RemoveTree(rel string) (bool, *storage.Error)
}

// WebBackendConfig registers one web-console backend.
type WebBackendConfig struct {
	ID        string
	Name      string
	Kind      string // "local", "webdav" or "s3"
	Backend   WebBackend
	Index     *indexdb.Index
	ReadOnly  bool
	Owner     string // username; empty means the administrator namespace
	AdminOnly bool

	// WebDAV metadata, preserved so the admin UI can edit/delete the
	// connection and write the managed libraries file.
	URL            string
	Username       string
	Password       string
	PasswordEnv    string
	TimeoutSeconds int
	IndexConfig    string
	IndexPath      string

	// S3 metadata, preserved so the admin UI can edit/delete the connection
	// and write the managed libraries file. Secrets never reach the browser.
	Endpoint     string
	Region       string
	Bucket       string
	Prefix       string
	AccessKey    string
	SecretKey    string
	SecretKeyEnv string
	PathStyle    string
}

// Config is the immutable HTTP server configuration.
type Config struct {
	Store          *storage.Store
	Index          *indexdb.Index
	Username       string
	Password       string
	Logger         *log.Logger
	WebBackends    []WebBackendConfig
	Users          *auth.Store
	UsersRoot      string
	UserIndexDir   string
	LibrariesPath  string
	WebDAVIndexDir string
}

type webBackendState struct {
	cfg       WebBackendConfig
	catalog   *catalog.Catalog
	writeMu   sync.Mutex
	recoverMu sync.Mutex
	recovered bool
}

// Server implements http.Handler.
type Server struct {
	store    *storage.Store
	catalog  *catalog.Catalog
	index    *indexdb.Index
	username string
	password string
	logger   *log.Logger
	mux      *http.ServeMux

	users          *auth.Store
	usersRoot      string
	userIndexDir   string
	librariesPath  string
	webDAVIndexDir string
	localStores    map[string]*storage.Store
	ownedMu        sync.Mutex
	ownedIndexes   []*indexdb.Index

	webMu       sync.RWMutex
	webBackends map[string]*webBackendState
	webOrder    []string
	webDefault  string
	webDAVOpMu  sync.Mutex

	objectTxMu sync.Mutex
	objectTxs  map[string]*objectUploadTx

	loginMu       sync.Mutex
	loginFailures map[string]loginFailure
}

// New builds the API handler.
func New(cfg Config) *Server {
	s := &Server{
		store:          cfg.Store,
		catalog:        catalog.New(cfg.Store),
		index:          cfg.Index,
		username:       cfg.Username,
		password:       cfg.Password,
		logger:         cfg.Logger,
		mux:            http.NewServeMux(),
		users:          cfg.Users,
		usersRoot:      strings.TrimSpace(cfg.UsersRoot),
		userIndexDir:   strings.TrimSpace(cfg.UserIndexDir),
		librariesPath:  strings.TrimSpace(cfg.LibrariesPath),
		webDAVIndexDir: strings.TrimSpace(cfg.WebDAVIndexDir),
		localStores:    map[string]*storage.Store{"local": cfg.Store},
		webBackends:    map[string]*webBackendState{},
		objectTxs:      map[string]*objectUploadTx{},
		loginFailures:  map[string]loginFailure{},
	}
	if len(cfg.WebBackends) == 0 {
		cfg.WebBackends = nil
	}
	// The local HTTP library always exists. Configured WebDAV libraries are
	// additive; they never replace it.
	local := WebBackendConfig{
		ID:      "local",
		Name:    "本地 HTTP",
		Kind:    "local",
		Backend: cfg.Store,
		Index:   cfg.Index,
	}
	s.webBackends[local.ID] = &webBackendState{
		cfg:     local,
		catalog: catalog.New(cfg.Store),
	}
	s.webOrder = append(s.webOrder, local.ID)

	// Normal users each get one local HTTP library. The admin keeps the
	// -root library (id=local); WebDAV libraries stay administrator-only.
	if s.users != nil {
		users, err := s.users.List()
		if err != nil {
			if s.logger != nil {
				s.logger.Printf("web: list users for libraries: %v", err)
			}
		}
		for _, user := range users {
			if user.Role != auth.RoleUser {
				continue
			}
			state, openErr := s.openLocalLibrary(user.LibraryID, user.DisplayName, user.Root, user.Username, false)
			if openErr != nil {
				if s.logger != nil {
					s.logger.Printf("web: open library for %s: %v", user.Username, openErr)
				}
				continue
			}
			s.webBackends[state.cfg.ID] = state
			s.webOrder = append(s.webOrder, state.cfg.ID)
			s.localStores[state.cfg.ID] = state.cfg.Backend.(*storage.Store)
		}
	}
	for _, backend := range cfg.WebBackends {
		if backend.Backend == nil || strings.TrimSpace(backend.ID) == "" {
			continue
		}
		id := strings.TrimSpace(backend.ID)
		if id == local.ID {
			if s.logger != nil {
				s.logger.Printf("web: ignoring remote backend with reserved id %q", id)
			}
			continue
		}
		if _, exists := s.webBackends[id]; exists {
			if s.logger != nil {
				s.logger.Printf("web: ignoring duplicate backend id %q", id)
			}
			continue
		}
		if backend.Name == "" {
			backend.Name = id
		}
		if backend.Kind == "" {
			backend.Kind = "webdav"
		}
		if backend.Kind == "webdav" || backend.Kind == "s3" {
			backend.AdminOnly = true
		}
		s.webBackends[id] = &webBackendState{
			cfg:     backend,
			catalog: catalog.New(backend.Backend),
		}
		s.webOrder = append(s.webOrder, id)
	}
	s.webDefault = "local"
	s.mux.HandleFunc("/v1/health", s.authAPI(s.handleHealth))
	s.mux.HandleFunc("/v1/objects", s.authAPI(s.handleObject))
	s.mux.HandleFunc("/v1/objects/mkdir", s.authAPI(func(w http.ResponseWriter, r *http.Request) {
		s.handleMkdir(w, r, r.URL.Query().Get("path"))
	}))
	s.mux.HandleFunc("/v1/objects/move", s.authAPI(s.handleMove))
	s.registerWebRoutes()
	// A process may have died between moving the old unit aside and publishing
	// the staged replacement. Recover before serving any reads or writes so a
	// request never observes a half-committed game.
	for _, id := range s.webOrder {
		if state := s.webBackends[id]; state != nil {
			if recoverErr := s.ensureBackendRecovered(state); recoverErr != nil && s.logger != nil {
				s.logger.Printf("web: startup recovery for %s deferred: %v", id, recoverErr)
			}
		}
	}
	return s
}

// openLocalLibrary creates a local store/index for a user library. The caller
// owns the returned state. Indexes opened here are closed by Server.Close.
func (s *Server) openLocalLibrary(id, name, root, owner string, readOnly bool) (*webBackendState, error) {
	id = strings.TrimSpace(id)
	root = strings.TrimSpace(root)
	if id == "" || root == "" {
		return nil, errors.New("empty library id or root")
	}
	if name == "" {
		name = id
	}
	if err := os.MkdirAll(root, 0o700); err != nil {
		return nil, err
	}
	store, err := storage.New(root, s.store.MaxBody())
	if err != nil {
		return nil, err
	}
	var index *indexdb.Index
	if s.userIndexDir != "" {
		if err := os.MkdirAll(s.userIndexDir, 0o700); err != nil {
			if s.logger != nil {
				s.logger.Printf("web: library %s index directory unavailable: %v", id, err)
			}
		} else {
			indexPath := filepath.Join(s.userIndexDir, "linksave-server-"+safeIndexName(id)+".sqlite")
			opened, openErr := indexdb.Open(indexPath, store, indexdb.Options{Logger: s.logger})
			if openErr != nil {
				if s.logger != nil {
					s.logger.Printf("web: library %s index disabled: %v", id, openErr)
				}
			} else {
				index = opened
				s.ownedMu.Lock()
				s.ownedIndexes = append(s.ownedIndexes, opened)
				s.ownedMu.Unlock()
			}
		}
	}
	return &webBackendState{
		cfg: WebBackendConfig{
			ID:        id,
			Name:      name,
			Kind:      "local",
			Backend:   store,
			Index:     index,
			ReadOnly:  readOnly,
			Owner:     owner,
			AdminOnly: false,
		},
		catalog: catalog.New(store),
	}, nil
}

func safeIndexName(id string) string {
	var b strings.Builder
	for _, r := range id {
		if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') ||
			(r >= '0' && r <= '9') || r == '-' || r == '_' {
			b.WriteRune(r)
		} else {
			b.WriteByte('_')
		}
	}
	if b.Len() == 0 {
		return "library"
	}
	return b.String()
}

// Close releases the optional SQLite indexes owned by the server.
func (s *Server) Close() error {
	s.ownedMu.Lock()
	indexes := append([]*indexdb.Index(nil), s.ownedIndexes...)
	s.ownedIndexes = nil
	s.ownedMu.Unlock()
	var first error
	for _, index := range indexes {
		if index == nil {
			continue
		}
		if err := index.Close(); err != nil && first == nil {
			first = err
		}
	}
	if s.index != nil {
		if err := s.index.Close(); err != nil && first == nil {
			first = err
		}
	}
	return first
}

// ServeHTTP implements http.Handler.
func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if s.logger != nil {
		start := r.Method + " " + r.URL.RequestURI()
		defer func() { s.logger.Printf("%s", start) }()
	}
	s.mux.ServeHTTP(w, r)
}

func (s *Server) handleHealth(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"service": "linksave-server",
		"api":     1,
		"version": Version,
	})
}

func (s *Server) handleObject(w http.ResponseWriter, r *http.Request) {
	if state := s.objectBackendState(r); state != nil {
		if recoverErr := s.ensureBackendRecovered(state); recoverErr != nil {
			writeError(w, http.StatusInternalServerError, "io", "recover interrupted transactions: "+recoverErr.Error())
			return
		}
		state.writeMu.Lock()
		defer state.writeMu.Unlock()
	}
	path := r.URL.Query().Get("path")
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		if r.URL.Query().Get("list") == "1" {
			s.handleList(w, r, path)
			return
		}
		if r.URL.Query().Get("stat") == "1" {
			s.handleStat(w, r, path)
			return
		}
		s.handleGet(w, r, path)
	case http.MethodPut:
		s.handlePut(w, r, path)
	case http.MethodDelete:
		s.handleDelete(w, r, path)
	default:
		methodNotAllowed(w, "GET, HEAD, PUT, DELETE")
	}
}

func (s *Server) handleGet(w http.ResponseWriter, r *http.Request, path string) {
	store, _, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	data, err := store.Get(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/octet-stream")
	w.Header().Set("Content-Length", strconv.Itoa(len(data)))
	w.WriteHeader(http.StatusOK)
	if r.Method != http.MethodHead {
		_, _ = w.Write(data)
	}
}

func (s *Server) handleStat(w http.ResponseWriter, r *http.Request, path string) {
	store, _, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	entry, err := store.Stat(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, entry)
}

func (s *Server) handleList(w http.ResponseWriter, r *http.Request, path string) {
	store, _, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	entries, err := store.List(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"entries": entries})
}

func (s *Server) handlePut(w http.ResponseWriter, r *http.Request, rel string) {
	store, index, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	if isProtectedActiveObjectPut(store, rel) {
		writeError(w, http.StatusConflict, "use_atomic_move", "direct writes to an active save unit are not allowed; upload a temporary file and MOVE it into place")
		return
	}
	limit := store.MaxBody()
	reader := http.MaxBytesReader(w, r.Body, limit+1)
	data, err := io.ReadAll(reader)
	if err != nil {
		var tooLarge *http.MaxBytesError
		if errors.As(err, &tooLarge) {
			writeError(w, http.StatusRequestEntityTooLarge, "body_too_large", "request body is too large")
			return
		}
		writeError(w, http.StatusBadRequest, "bad_request", err.Error())
		return
	}
	target := rel
	isTemp := false
	if base := path.Base(rel); safeRelativePath(rel) {
		if _, _, ok := splitObjectTempName(base); ok && looksLikeSaveUnitDir(path.Dir(rel)) {
			target = hiddenObjectTempPath(path.Dir(rel), base)
			isTemp = true
			if _, mkErr := store.Mkdir(path.Dir(target)); mkErr != nil {
				writeStoreError(w, mkErr)
				return
			}
		}
	}
	created, putErr := store.Put(target, data)
	if putErr != nil {
		writeStoreError(w, putErr)
		return
	}
	if !isTemp {
		s.markStoreIndexDirty(index)
	}
	if created {
		w.WriteHeader(http.StatusCreated)
	} else {
		w.WriteHeader(http.StatusNoContent)
	}
}

func (s *Server) handleDelete(w http.ResponseWriter, r *http.Request, rel string) {
	store, index, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	if safeRelativePath(rel) {
		if base := path.Base(rel); base != "" {
			if _, _, isTemp := splitObjectTempName(base); isTemp && looksLikeSaveUnitDir(path.Dir(rel)) {
				deleted, err := store.RemoveTree(hiddenObjectTempPath(path.Dir(rel), base))
				if err != nil {
					writeStoreError(w, err)
					return
				}
				if !deleted {
					writeError(w, http.StatusNotFound, "not_found", "object not found")
					return
				}
				w.WriteHeader(http.StatusNoContent)
				return
			}
		}
	}
	deleted, err := store.Delete(rel)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if !deleted {
		writeError(w, http.StatusNotFound, "not_found", "object not found")
		return
	}
	s.markStoreIndexDirty(index)
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleMkdir(w http.ResponseWriter, r *http.Request, path string) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if state := s.objectBackendState(r); state != nil {
		if recoverErr := s.ensureBackendRecovered(state); recoverErr != nil {
			writeError(w, http.StatusInternalServerError, "io", "recover interrupted transactions: "+recoverErr.Error())
			return
		}
		state.writeMu.Lock()
		defer state.writeMu.Unlock()
	}
	store, index, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	created, err := store.Mkdir(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if created {
		s.markStoreIndexDirty(index)
		w.WriteHeader(http.StatusCreated)
	} else {
		w.WriteHeader(http.StatusNoContent)
	}
}

func (s *Server) handleMove(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	state := s.objectBackendState(r)
	if state != nil {
		if recoverErr := s.ensureBackendRecovered(state); recoverErr != nil {
			writeError(w, http.StatusInternalServerError, "io", "recover interrupted transactions: "+recoverErr.Error())
			return
		}
		state.writeMu.Lock()
		defer state.writeMu.Unlock()
	}
	store, index, ok := s.requireObjectStore(w, r)
	if !ok {
		return
	}
	defer r.Body.Close()
	var request struct {
		From      string `json:"from"`
		To        string `json:"to"`
		Overwrite bool   `json:"overwrite"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 1<<20))
	if err := decoder.Decode(&request); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	if state != nil && s.tryAtomicObjectMove(w, state, store, index, request.From, request.To) {
		return
	}
	moved, err := store.Move(request.From, request.To, request.Overwrite)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if !moved {
		writeError(w, http.StatusConflict, "conflict", "move did not happen")
		return
	}
	s.markStoreIndexDirty(index)
	w.WriteHeader(http.StatusOK)
}

func writeStoreError(w http.ResponseWriter, err *storage.Error) {
	writeError(w, err.Status, err.Code, err.Message)
}

func writeError(w http.ResponseWriter, status int, code, message string) {
	writeJSON(w, status, map[string]any{
		"ok":     false,
		"error":  code,
		"detail": message,
	})
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}

func methodNotAllowed(w http.ResponseWriter, allow string) {
	w.Header().Set("Allow", allow)
	writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
}

// NormalizeBasePath is used by callers that mount the handler under a prefix.
func NormalizeBasePath(value string) string {
	value = strings.TrimSpace(value)
	if value == "" || value == "/" {
		return ""
	}
	if !strings.HasPrefix(value, "/") {
		value = "/" + value
	}
	return strings.TrimRight(value, "/")
}
