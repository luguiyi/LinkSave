package httpapi

import (
	"context"
	"crypto/subtle"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const (
	sessionCookieName = "linksave_session"
	loginWindow       = 15 * time.Minute
	loginMaxFailures  = 5
)

type loginFailure struct {
	count int
	start time.Time
}

type authContextKey struct{}

func requestWithUser(r *http.Request, user *auth.User) *http.Request {
	return r.WithContext(context.WithValue(r.Context(), authContextKey{}, user))
}

func userFromRequest(r *http.Request) *auth.User {
	user, _ := r.Context().Value(authContextKey{}).(*auth.User)
	return user
}

func (s *Server) legacyUser() *auth.User {
	name := strings.TrimSpace(s.username)
	if name == "" {
		name = "admin"
	}
	return &auth.User{Username: name, DisplayName: name, Role: auth.RoleAdmin, Enabled: true}
}

func (s *Server) authenticationEnabled() bool {
	return s.users != nil || strings.TrimSpace(s.username) != ""
}

func (s *Server) legacyBasicOK(r *http.Request) bool {
	if s.username == "" {
		return true
	}
	user, pass, ok := r.BasicAuth()
	if !ok {
		return false
	}
	return subtle.ConstantTimeCompare([]byte(user), []byte(s.username)) == 1 &&
		subtle.ConstantTimeCompare([]byte(pass), []byte(s.password)) == 1
}

// authenticateBasic returns the user for API v1 (LinkSave CLI) and legacy
// deployments. With a users database, Basic is the only accepted API method.
func (s *Server) authenticateBasic(r *http.Request) (*auth.User, error) {
	if s.users == nil {
		if !s.legacyBasicOK(r) {
			return nil, auth.ErrUnauthorized
		}
		return s.legacyUser(), nil
	}
	username, password, ok := r.BasicAuth()
	if !ok {
		return nil, auth.ErrUnauthorized
	}
	user, err := s.users.Authenticate(username, password)
	if err != nil {
		return nil, err
	}
	return &user, nil
}

// authenticateWeb prefers the browser session and falls back to Basic for
// tests, reverse proxies or API clients that opt into the web endpoints.
func (s *Server) authenticateWeb(r *http.Request) (*auth.User, error) {
	if s.users == nil {
		if !s.legacyBasicOK(r) {
			return nil, auth.ErrUnauthorized
		}
		return s.legacyUser(), nil
	}
	if cookie, err := r.Cookie(sessionCookieName); err == nil && cookie.Value != "" {
		if user, lookupErr := s.users.LookupSession(cookie.Value); lookupErr == nil {
			return &user, nil
		}
	}
	if user, err := s.authenticateBasic(r); err == nil {
		return user, nil
	}
	return nil, auth.ErrUnauthorized
}

func (s *Server) authAPI(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		user, err := s.authenticateBasic(r)
		if err != nil && s.users != nil &&
			(r.Method == http.MethodGet || r.Method == http.MethodHead) {
			// The web console's file browser is intentionally read-only and
			// uses the browser session instead of Basic credentials.
			user, err = s.authenticateWeb(r)
		}
		if err != nil {
			w.Header().Set("WWW-Authenticate", `Basic realm="linksave-server"`)
			writeError(w, http.StatusUnauthorized, "auth", "authentication required")
			return
		}
		next(w, requestWithUser(r, user))
	}
}

func (s *Server) authWeb(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		user, err := s.authenticateWeb(r)
		if err != nil {
			if s.users == nil && s.username != "" {
				w.Header().Set("WWW-Authenticate", `Basic realm="linksave-server"`)
			}
			// Do not send WWW-Authenticate in session mode: the SPA needs to
			// render its login form instead of a browser Basic-auth popup.
			writeError(w, http.StatusUnauthorized, "auth", "authentication required")
			return
		}
		next(w, requestWithUser(r, user))
	}
}

func (s *Server) authAdmin(next http.HandlerFunc) http.HandlerFunc {
	return s.authWeb(func(w http.ResponseWriter, r *http.Request) {
		user := userFromRequest(r)
		if user == nil || user.Role != auth.RoleAdmin {
			writeError(w, http.StatusForbidden, "forbidden", "administrator role required")
			return
		}
		next(w, r)
	})
}

// objectStore selects the local store for the authenticated user. The admin
// always uses the -root store; a normal user uses their own local library.
func (s *Server) objectStore(r *http.Request) (*storage.Store, *indexdb.Index) {
	user := userFromRequest(r)
	if user == nil || user.Role == auth.RoleAdmin {
		return s.store, s.index
	}
	s.webMu.RLock()
	state := s.webBackends[user.LibraryID]
	store := s.localStores[user.LibraryID]
	s.webMu.RUnlock()
	if state == nil || store == nil {
		return nil, nil
	}
	return store, state.cfg.Index
}

func (s *Server) objectBackendState(r *http.Request) *webBackendState {
	user := userFromRequest(r)
	id := "local"
	if user != nil && user.Role != auth.RoleAdmin {
		id = user.LibraryID
	}
	s.webMu.RLock()
	state := s.webBackends[id]
	s.webMu.RUnlock()
	return state
}

func (s *Server) requireObjectStore(w http.ResponseWriter, r *http.Request) (*storage.Store, *indexdb.Index, bool) {
	store, index := s.objectStore(r)
	if store == nil {
		writeError(w, http.StatusForbidden, "forbidden", "no local library for this account")
		return nil, nil, false
	}
	return store, index, true
}

func (s *Server) markStoreIndexDirty(index *indexdb.Index) {
	if index != nil {
		index.MarkDirty()
	}
}

func (s *Server) markRequestIndexDirty(r *http.Request) {
	_, index := s.objectStore(r)
	s.markStoreIndexDirty(index)
}

// handleWebSession is public: the SPA uses it to decide between the login page
// and the console. It never returns a password hash.
func (s *Server) handleWebSession(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		methodNotAllowed(w, "GET")
		return
	}
	if s.users == nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":            true,
			"mode":          "legacy",
			"authenticated": true,
			"user":          s.legacyUser(),
		})
		return
	}
	if user, err := s.authenticateWeb(r); err == nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":            true,
			"mode":          "session",
			"authenticated": true,
			"user":          user,
		})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":            true,
		"mode":          "session",
		"authenticated": false,
		"user":          nil,
	})
}

type webLoginRequest struct {
	Username string `json:"username"`
	Password string `json:"password"`
}

func loginClientKey(r *http.Request) string {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err == nil && host != "" {
		return host
	}
	return strings.TrimSpace(r.RemoteAddr)
}

func (s *Server) loginAllowed(r *http.Request) bool {
	s.loginMu.Lock()
	defer s.loginMu.Unlock()
	key := loginClientKey(r)
	entry, ok := s.loginFailures[key]
	if !ok {
		return true
	}
	if time.Since(entry.start) >= loginWindow {
		delete(s.loginFailures, key)
		return true
	}
	return entry.count < loginMaxFailures
}

func (s *Server) recordLoginFailure(r *http.Request) {
	s.loginMu.Lock()
	defer s.loginMu.Unlock()
	key := loginClientKey(r)
	entry, ok := s.loginFailures[key]
	if !ok || time.Since(entry.start) >= loginWindow {
		s.loginFailures[key] = loginFailure{count: 1, start: time.Now()}
		return
	}
	entry.count++
	s.loginFailures[key] = entry
}

func (s *Server) clearLoginFailures(r *http.Request) {
	s.loginMu.Lock()
	defer s.loginMu.Unlock()
	delete(s.loginFailures, loginClientKey(r))
}

func (s *Server) handleWebLogin(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if s.users == nil {
		writeError(w, http.StatusBadRequest, "auth_not_configured", "user login is not configured")
		return
	}
	if !s.loginAllowed(r) {
		writeError(w, http.StatusTooManyRequests, "too_many_requests", "too many login attempts; try again later")
		return
	}
	defer r.Body.Close()
	var request webLoginRequest
	if err := decodeJSONBody(r, &request, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	user, err := s.users.Authenticate(request.Username, request.Password)
	if err != nil {
		s.recordLoginFailure(r)
		writeError(w, http.StatusUnauthorized, "auth", "invalid username or password")
		return
	}
	s.clearLoginFailures(r)
	if old, cookieErr := r.Cookie(sessionCookieName); cookieErr == nil && old.Value != "" {
		s.users.DeleteSession(old.Value)
	}
	token, expires, err := s.users.CreateSession(user.Username)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", "could not create session")
		return
	}
	maxAge := int(time.Until(expires).Seconds())
	if maxAge < 1 {
		maxAge = 1
	}
	http.SetCookie(w, &http.Cookie{
		Name:     sessionCookieName,
		Value:    token,
		Path:     "/",
		HttpOnly: true,
		Secure:   r.TLS != nil,
		SameSite: http.SameSiteLaxMode,
		MaxAge:   maxAge,
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":   true,
		"user": user,
	})
}

func decodeJSONBody(r *http.Request, target any, limit int64) error {
	return json.NewDecoder(io.LimitReader(r.Body, limit)).Decode(target)
}

func (s *Server) handleWebLogout(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if cookie, err := r.Cookie(sessionCookieName); err == nil && s.users != nil {
		s.users.DeleteSession(cookie.Value)
	}
	http.SetCookie(w, &http.Cookie{
		Name:     sessionCookieName,
		Value:    "",
		Path:     "/",
		HttpOnly: true,
		Secure:   r.TLS != nil,
		SameSite: http.SameSiteLaxMode,
		MaxAge:   -1,
	})
	w.WriteHeader(http.StatusNoContent)
}
