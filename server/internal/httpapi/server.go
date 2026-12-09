// Package httpapi exposes the linksave-server HTTP backend API v1.
package httpapi

import (
	"crypto/subtle"
	"encoding/json"
	"errors"
	"io"
	"log"
	"net/http"
	"strconv"
	"strings"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
)

// Version is the server's own version; it is independent of LinkSave's CLI
// protocol and cloud layout versions. Release builds override it with
// -ldflags "-X .../internal/httpapi.Version=<version>".
var Version = "0.3.0"

// Config is the immutable HTTP server configuration.
type Config struct {
	Store    *storage.Store
	Index    *indexdb.Index
	Username string
	Password string
	Logger   *log.Logger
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
}

// New builds the API handler.
func New(cfg Config) *Server {
	s := &Server{
		store:    cfg.Store,
		catalog:  catalog.New(cfg.Store),
		index:    cfg.Index,
		username: cfg.Username,
		password: cfg.Password,
		logger:   cfg.Logger,
		mux:      http.NewServeMux(),
	}
	s.mux.HandleFunc("/v1/health", s.auth(s.handleHealth))
	s.mux.HandleFunc("/v1/objects", s.auth(s.handleObject))
	s.mux.HandleFunc("/v1/objects/mkdir", s.auth(func(w http.ResponseWriter, r *http.Request) {
		s.handleMkdir(w, r, r.URL.Query().Get("path"))
	}))
	s.mux.HandleFunc("/v1/objects/move", s.auth(s.handleMove))
	s.registerWebRoutes()
	return s
}

// Close releases the optional SQLite index.
func (s *Server) Close() error {
	if s.index == nil {
		return nil
	}
	return s.index.Close()
}

func (s *Server) markIndexDirty() {
	if s.index != nil {
		s.index.MarkDirty()
	}
}

// ServeHTTP implements http.Handler.
func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if s.logger != nil {
		start := r.Method + " " + r.URL.RequestURI()
		defer func() { s.logger.Printf("%s", start) }()
	}
	s.mux.ServeHTTP(w, r)
}

func (s *Server) auth(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if s.username != "" {
			user, pass, ok := r.BasicAuth()
			if !ok ||
				subtle.ConstantTimeCompare([]byte(user), []byte(s.username)) != 1 ||
				subtle.ConstantTimeCompare([]byte(pass), []byte(s.password)) != 1 {
				w.Header().Set("WWW-Authenticate", `Basic realm="linksave-server"`)
				writeError(w, http.StatusUnauthorized, "auth", "authentication required")
				return
			}
		}
		next(w, r)
	}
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
	data, err := s.store.Get(path)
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

func (s *Server) handleStat(w http.ResponseWriter, _ *http.Request, path string) {
	entry, err := s.store.Stat(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, entry)
}

func (s *Server) handleList(w http.ResponseWriter, _ *http.Request, path string) {
	entries, err := s.store.List(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"entries": entries})
}

func (s *Server) handlePut(w http.ResponseWriter, r *http.Request, path string) {
	limit := s.store.MaxBody()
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
	created, putErr := s.store.Put(path, data)
	if putErr != nil {
		writeStoreError(w, putErr)
		return
	}
	s.markIndexDirty()
	if created {
		w.WriteHeader(http.StatusCreated)
	} else {
		w.WriteHeader(http.StatusNoContent)
	}
}

func (s *Server) handleDelete(w http.ResponseWriter, _ *http.Request, path string) {
	deleted, err := s.store.Delete(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if !deleted {
		writeError(w, http.StatusNotFound, "not_found", "object not found")
		return
	}
	s.markIndexDirty()
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) handleMkdir(w http.ResponseWriter, r *http.Request, path string) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	created, err := s.store.Mkdir(path)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if created {
		s.markIndexDirty()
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
	moved, err := s.store.Move(request.From, request.To, request.Overwrite)
	if err != nil {
		writeStoreError(w, err)
		return
	}
	if !moved {
		writeError(w, http.StatusConflict, "conflict", "move did not happen")
		return
	}
	s.markIndexDirty()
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
