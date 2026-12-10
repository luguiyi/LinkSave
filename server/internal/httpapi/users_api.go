package httpapi

import (
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"strings"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/storage"
)

type createUserRequest struct {
	Username    string `json:"username"`
	DisplayName string `json:"display_name"`
	Password    string `json:"password"`
}

type updateUserRequest struct {
	DisplayName string `json:"display_name"`
	Password    string `json:"password"`
	Enabled     *bool  `json:"enabled"`
}

func (s *Server) handleWebUsers(w http.ResponseWriter, r *http.Request) {
	if s.users == nil {
		writeError(w, http.StatusBadRequest, "users_not_configured", "user management is not configured")
		return
	}
	switch r.Method {
	case http.MethodGet, http.MethodHead:
		s.listWebUsers(w, r)
	case http.MethodPost:
		if r.Header.Get(webCSRFHeader) != "1" {
			writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
			return
		}
		s.createWebUser(w, r)
	default:
		methodNotAllowed(w, "GET, HEAD, POST")
	}
}

func (s *Server) listWebUsers(w http.ResponseWriter, r *http.Request) {
	users, err := s.users.List()
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	result := make([]map[string]any, 0, len(users))
	for _, user := range users {
		result = append(result, s.userPayload(user))
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":    true,
		"users": result,
	})
}

func (s *Server) createWebUser(w http.ResponseWriter, r *http.Request) {
	if strings.TrimSpace(s.usersRoot) == "" {
		writeError(w, http.StatusInternalServerError, "users_root_not_configured", "users root is not configured")
		return
	}
	defer r.Body.Close()
	var request createUserRequest
	if err := decodeJSONBody(r, &request, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return
	}
	username, err := auth.NormalizeUsername(request.Username)
	if err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid username")
		return
	}
	if len(request.Password) < 8 {
		writeError(w, http.StatusBadRequest, "bad_request", "password must be at least 8 characters")
		return
	}
	libraryID := auth.LibraryIDFor(username)
	root := filepath.Join(s.usersRoot, username)
	if !pathInside(s.usersRoot, root) {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid user root")
		return
	}
	user, err := s.users.CreateUser(username, request.DisplayName, request.Password, auth.RoleUser, libraryID, root)
	if err != nil {
		switch {
		case errors.Is(err, auth.ErrConflict):
			writeError(w, http.StatusConflict, "conflict", "username already exists")
		case errors.Is(err, auth.ErrInvalid):
			writeError(w, http.StatusBadRequest, "bad_request", "invalid user data")
		default:
			writeError(w, http.StatusInternalServerError, "io", err.Error())
		}
		return
	}
	state, openErr := s.openLocalLibrary(libraryID, user.DisplayName, root, user.Username, false)
	if openErr != nil {
		_ = s.users.Delete(username)
		_ = os.RemoveAll(root)
		writeError(w, http.StatusInternalServerError, "io", openErr.Error())
		return
	}
	s.addLocalLibraryState(state)
	writeJSON(w, http.StatusCreated, map[string]any{
		"ok":      true,
		"user":    s.userPayload(user),
		"library": s.libraryInfo(state),
	})
}

func (s *Server) handleWebUser(w http.ResponseWriter, r *http.Request) {
	if s.users == nil {
		writeError(w, http.StatusBadRequest, "users_not_configured", "user management is not configured")
		return
	}
	username := strings.TrimPrefix(r.URL.Path, "/v1/web/users/")
	username = strings.Trim(username, "/")
	if username == "" || strings.Contains(username, "/") {
		writeError(w, http.StatusNotFound, "not_found", "user not found")
		return
	}
	if r.Method != http.MethodPatch {
		methodNotAllowed(w, "PATCH")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
		return
	}
	if err := s.updateWebUser(w, r, username); err != nil {
		// updateWebUser has already written a specific response.
		return
	}
}

func (s *Server) updateWebUser(w http.ResponseWriter, r *http.Request, username string) error {
	defer r.Body.Close()
	var request updateUserRequest
	if err := decodeJSONBody(r, &request, 1<<20); err != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "invalid JSON body")
		return err
	}
	actor := userFromRequest(r)
	target, err := s.users.Get(username)
	if err != nil {
		writeError(w, http.StatusNotFound, "not_found", "user not found")
		return err
	}
	if actor != nil && actor.Username == target.Username && request.Enabled != nil && !*request.Enabled {
		writeError(w, http.StatusBadRequest, "bad_request", "cannot disable your own account")
		return errors.New("self disable")
	}
	if request.Enabled != nil && !*request.Enabled && target.Role == auth.RoleAdmin {
		all, listErr := s.users.List()
		if listErr == nil {
			enabledAdmins := 0
			for _, account := range all {
				if account.Role == auth.RoleAdmin && account.Enabled {
					enabledAdmins++
				}
			}
			if enabledAdmins <= 1 {
				writeError(w, http.StatusBadRequest, "bad_request", "cannot disable the last administrator")
				return errors.New("last administrator")
			}
		}
	}
	if request.DisplayName != "" {
		if err := s.users.SetDisplayName(username, request.DisplayName); err != nil {
			writeError(w, http.StatusBadRequest, "bad_request", "invalid display name")
			return err
		}
	}
	if request.Password != "" {
		if err := s.users.SetPassword(username, request.Password); err != nil {
			writeError(w, http.StatusBadRequest, "bad_request", "password must be at least 8 characters")
			return err
		}
	}
	if request.Enabled != nil {
		if err := s.users.SetEnabled(username, *request.Enabled); err != nil {
			writeError(w, http.StatusInternalServerError, "io", err.Error())
			return err
		}
	}
	updated, err := s.users.Get(username)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return err
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":   true,
		"user": s.userPayload(updated),
	})
	return nil
}

func (s *Server) userPayload(user auth.User) map[string]any {
	user.PasswordHash = ""
	return map[string]any{
		"username":     user.Username,
		"display_name": user.DisplayName,
		"role":         user.Role,
		"enabled":      user.Enabled,
		"library_id":   user.LibraryID,
		"root":         user.Root,
		"created_at":   user.CreatedAt,
		"updated_at":   user.UpdatedAt,
	}
}

func pathInside(base, target string) bool {
	baseAbs, err := filepath.Abs(base)
	if err != nil {
		return false
	}
	targetAbs, err := filepath.Abs(target)
	if err != nil {
		return false
	}
	rel, err := filepath.Rel(baseAbs, targetAbs)
	if err != nil {
		return false
	}
	return rel != "." && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

// addLocalLibraryState registers a dynamically created user library.
func (s *Server) addLocalLibraryState(state *webBackendState) {
	if state == nil || state.cfg.ID == "" {
		return
	}
	s.webMu.Lock()
	defer s.webMu.Unlock()
	if _, exists := s.webBackends[state.cfg.ID]; exists {
		return
	}
	s.webBackends[state.cfg.ID] = state
	s.webOrder = append(s.webOrder, state.cfg.ID)
	if store, ok := state.cfg.Backend.(*storage.Store); ok {
		s.localStores[state.cfg.ID] = store
	}
}
