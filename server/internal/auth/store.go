// Package auth stores users, password hashes and web sessions for the
// multi-user web console. It is deliberately separate from the rebuildable
// catalog index: deleting an index must never delete a user or a session.
package auth

import (
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"golang.org/x/crypto/bcrypt"

	_ "modernc.org/sqlite"
)

const (
	RoleAdmin = "admin"
	RoleUser  = "user"

	// SessionTTL is the default browser session lifetime.
	SessionTTL = 12 * time.Hour
)

var (
	ErrInvalid      = errors.New("invalid user data")
	ErrConflict     = errors.New("user already exists")
	ErrNotFound     = errors.New("user not found")
	ErrUnauthorized = errors.New("invalid credentials")
	ErrDisabled     = errors.New("user is disabled")
)

var usernamePattern = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`)

// User is the public description of an account. PasswordHash is never exposed
// through JSON and is cleared by callers before returning it to the browser.
type User struct {
	Username     string    `json:"username"`
	DisplayName  string    `json:"display_name"`
	Role         string    `json:"role"`
	Enabled      bool      `json:"enabled"`
	LibraryID    string    `json:"library_id"`
	Root         string    `json:"root"`
	CreatedAt    time.Time `json:"created_at"`
	UpdatedAt    time.Time `json:"updated_at"`
	PasswordHash string    `json:"-"`
}

// Store is the durable users/sessions database.
type Store struct {
	db         *sql.DB
	sessionTTL time.Duration
	now        func() time.Time
}

// Open opens (and creates) the users database at path.
func Open(path string) (*Store, error) {
	path = strings.TrimSpace(path)
	if path == "" {
		return nil, errors.New("users database path is empty")
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return nil, fmt.Errorf("create users database directory: %w", err)
	}
	dsn := "file:" + filepath.ToSlash(path) + "?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(1)"
	db, err := sql.Open("sqlite", dsn)
	if err != nil {
		return nil, fmt.Errorf("open users database: %w", err)
	}
	db.SetMaxOpenConns(4)
	store := &Store{db: db, sessionTTL: SessionTTL, now: time.Now}
	if err := store.migrate(); err != nil {
		_ = db.Close()
		return nil, err
	}
	if err := os.Chmod(path, 0o600); err != nil {
		if !errors.Is(err, os.ErrPermission) {
			_ = db.Close()
			return nil, fmt.Errorf("restrict users database permissions: %w", err)
		}
	}
	return store, nil
}

func (s *Store) migrate() error {
	const schema = `
CREATE TABLE IF NOT EXISTS users (
  username TEXT PRIMARY KEY,
  display_name TEXT NOT NULL,
  password_hash TEXT NOT NULL,
  role TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  library_id TEXT NOT NULL,
  root TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
  token_hash TEXT PRIMARY KEY,
  username TEXT NOT NULL,
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  FOREIGN KEY(username) REFERENCES users(username) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS sessions_expires_at ON sessions(expires_at);
`
	if _, err := s.db.Exec(schema); err != nil {
		return fmt.Errorf("initialize users database: %w", err)
	}
	return nil
}

// Close closes the users database.
func (s *Store) Close() error {
	if s.db == nil {
		return nil
	}
	return s.db.Close()
}

// SetSessionTTL overrides the session lifetime (used by tests).
func (s *Store) SetSessionTTL(ttl time.Duration) {
	if ttl > 0 {
		s.sessionTTL = ttl
	}
}

// Count returns the number of users.
func (s *Store) Count() (int, error) {
	var count int
	if err := s.db.QueryRow(`SELECT COUNT(*) FROM users`).Scan(&count); err != nil {
		return 0, err
	}
	return count, nil
}

// NormalizeUsername validates a portable account name.
func NormalizeUsername(value string) (string, error) {
	value = strings.TrimSpace(value)
	if !usernamePattern.MatchString(value) {
		return "", ErrInvalid
	}
	return value, nil
}

// LibraryIDFor returns the deterministic library id for a normal user.
func LibraryIDFor(username string) string {
	return "user-" + username
}

// CreateUser inserts an account. root and libraryID are supplied by the server
// so the auth package never invents filesystem locations.
func (s *Store) CreateUser(username, displayName, password, role, libraryID, root string) (User, error) {
	username, err := NormalizeUsername(username)
	if err != nil {
		return User{}, err
	}
	if role == "" {
		role = RoleUser
	}
	if role != RoleAdmin && role != RoleUser {
		return User{}, ErrInvalid
	}
	if strings.TrimSpace(libraryID) == "" || strings.TrimSpace(root) == "" {
		return User{}, ErrInvalid
	}
	if role == RoleUser && len(password) < 8 {
		return User{}, ErrInvalid
	}
	displayName = strings.TrimSpace(displayName)
	if displayName == "" {
		displayName = username
	}
	hash, err := hashPassword(password)
	if err != nil {
		return User{}, err
	}
	now := s.now().UTC()
	_, err = s.db.Exec(`INSERT INTO users
		(username, display_name, password_hash, role, enabled, library_id, root, created_at, updated_at)
		VALUES (?, ?, ?, ?, 1, ?, ?, ?, ?)`,
		username, displayName, hash, role, libraryID, root, now.Format(time.RFC3339), now.Format(time.RFC3339))
	if err != nil {
		if isUniqueError(err) {
			return User{}, ErrConflict
		}
		return User{}, err
	}
	return User{
		Username: username, DisplayName: displayName, Role: role, Enabled: true,
		LibraryID: libraryID, Root: root, CreatedAt: now, UpdatedAt: now,
	}, nil
}

// BootstrapAdmin creates the first administrator only when the database is
// empty. It is intended for the first startup with -users-db.
func (s *Store) BootstrapAdmin(username, password, libraryID, root string) (User, error) {
	count, err := s.Count()
	if err != nil {
		return User{}, err
	}
	if count != 0 {
		return User{}, ErrConflict
	}
	username, err = NormalizeUsername(username)
	if err != nil {
		return User{}, err
	}
	if len(password) < 8 {
		return User{}, ErrInvalid
	}
	return s.CreateUser(username, username, password, RoleAdmin, libraryID, root)
}

// Get returns one user by username.
func (s *Store) Get(username string) (User, error) {
	row := s.db.QueryRow(`SELECT username, display_name, password_hash, role, enabled,
		library_id, root, created_at, updated_at FROM users WHERE username = ?`, username)
	return scanUser(row)
}

// List returns all users ordered by username.
func (s *Store) List() ([]User, error) {
	rows, err := s.db.Query(`SELECT username, display_name, password_hash, role, enabled,
		library_id, root, created_at, updated_at FROM users ORDER BY username`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var users []User
	for rows.Next() {
		user, scanErr := scanUser(rows)
		if scanErr != nil {
			return nil, scanErr
		}
		users = append(users, user)
	}
	return users, rows.Err()
}

// Authenticate verifies a password and returns the enabled account.
func (s *Store) Authenticate(username, password string) (User, error) {
	user, err := s.Get(strings.TrimSpace(username))
	if err != nil {
		return User{}, ErrUnauthorized
	}
	if !user.Enabled {
		return User{}, ErrDisabled
	}
	if err := bcrypt.CompareHashAndPassword([]byte(user.PasswordHash), []byte(password)); err != nil {
		return User{}, ErrUnauthorized
	}
	user.PasswordHash = ""
	return user, nil
}

// SetPassword changes a password and invalidates all sessions for the user.
func (s *Store) SetPassword(username, password string) error {
	if len(password) < 8 {
		return ErrInvalid
	}
	hash, err := hashPassword(password)
	if err != nil {
		return err
	}
	result, err := s.db.Exec(`UPDATE users SET password_hash = ?, updated_at = ? WHERE username = ?`,
		hash, s.now().UTC().Format(time.RFC3339), username)
	if err != nil {
		return err
	}
	if changed, _ := result.RowsAffected(); changed == 0 {
		return ErrNotFound
	}
	return s.DeleteSessions(username)
}

// SetEnabled enables or disables an account and invalidates its sessions when disabled.
func (s *Store) SetEnabled(username string, enabled bool) error {
	result, err := s.db.Exec(`UPDATE users SET enabled = ?, updated_at = ? WHERE username = ?`,
		boolInt(enabled), s.now().UTC().Format(time.RFC3339), username)
	if err != nil {
		return err
	}
	if changed, _ := result.RowsAffected(); changed == 0 {
		return ErrNotFound
	}
	if !enabled {
		return s.DeleteSessions(username)
	}
	return nil
}

// SetDisplayName changes the non-unique display name.
func (s *Store) SetDisplayName(username, displayName string) error {
	displayName = strings.TrimSpace(displayName)
	if displayName == "" {
		return ErrInvalid
	}
	result, err := s.db.Exec(`UPDATE users SET display_name = ?, updated_at = ? WHERE username = ?`,
		displayName, s.now().UTC().Format(time.RFC3339), username)
	if err != nil {
		return err
	}
	if changed, _ := result.RowsAffected(); changed == 0 {
		return ErrNotFound
	}
	return nil
}

// Delete removes a user row and its sessions. The filesystem library is not
// touched; callers should disable accounts rather than delete data.
func (s *Store) Delete(username string) error {
	result, err := s.db.Exec(`DELETE FROM users WHERE username = ?`, username)
	if err != nil {
		return err
	}
	if changed, _ := result.RowsAffected(); changed == 0 {
		return ErrNotFound
	}
	return nil
}

// CreateSession creates a random web session token. Only the SHA-256 hash is
// stored in the database.
func (s *Store) CreateSession(username string) (token string, expires time.Time, err error) {
	user, err := s.Get(username)
	if err != nil {
		return "", time.Time{}, ErrUnauthorized
	}
	if !user.Enabled {
		return "", time.Time{}, ErrDisabled
	}
	raw := make([]byte, 32)
	if _, err := rand.Read(raw); err != nil {
		return "", time.Time{}, err
	}
	token = base64.RawURLEncoding.EncodeToString(raw)
	now := s.now().UTC()
	expires = now.Add(s.sessionTTL)
	_, err = s.db.Exec(`INSERT INTO sessions(token_hash, username, created_at, expires_at)
		VALUES (?, ?, ?, ?)`,
		hashToken(token), username, now.Format(time.RFC3339), expires.Format(time.RFC3339))
	if err != nil {
		return "", time.Time{}, err
	}
	_, _ = s.db.Exec(`DELETE FROM sessions WHERE expires_at <= ?`, now.Format(time.RFC3339))
	return token, expires, nil
}

// LookupSession resolves a browser token to an enabled user.
func (s *Store) LookupSession(token string) (User, error) {
	token = strings.TrimSpace(token)
	if token == "" {
		return User{}, ErrUnauthorized
	}
	row := s.db.QueryRow(`SELECT u.username, u.display_name, u.password_hash, u.role, u.enabled,
		u.library_id, u.root, u.created_at, u.updated_at
		FROM sessions s JOIN users u ON u.username = s.username
		WHERE s.token_hash = ? AND s.expires_at > ?`,
		hashToken(token), s.now().UTC().Format(time.RFC3339))
	user, err := scanUser(row)
	if err != nil {
		return User{}, ErrUnauthorized
	}
	if !user.Enabled {
		return User{}, ErrDisabled
	}
	user.PasswordHash = ""
	return user, nil
}

// DeleteSession revokes one browser session.
func (s *Store) DeleteSession(token string) {
	if strings.TrimSpace(token) == "" {
		return
	}
	_, _ = s.db.Exec(`DELETE FROM sessions WHERE token_hash = ?`, hashToken(token))
}

// DeleteSessions revokes every session for a user.
func (s *Store) DeleteSessions(username string) error {
	_, err := s.db.Exec(`DELETE FROM sessions WHERE username = ?`, username)
	return err
}

func hashPassword(password string) (string, error) {
	if password == "" {
		return "", ErrInvalid
	}
	hash, err := bcrypt.GenerateFromPassword([]byte(password), 12)
	if err != nil {
		return "", err
	}
	return string(hash), nil
}

func hashToken(token string) string {
	sum := sha256.Sum256([]byte(token))
	return hex.EncodeToString(sum[:])
}

func scanUser(scanner interface{ Scan(...any) error }) (User, error) {
	var user User
	var enabled int
	var created, updated string
	if err := scanner.Scan(&user.Username, &user.DisplayName, &user.PasswordHash, &user.Role,
		&enabled, &user.LibraryID, &user.Root, &created, &updated); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return User{}, ErrNotFound
		}
		return User{}, err
	}
	user.Enabled = enabled != 0
	user.CreatedAt, _ = time.Parse(time.RFC3339, created)
	user.UpdatedAt, _ = time.Parse(time.RFC3339, updated)
	return user, nil
}

func boolInt(value bool) int {
	if value {
		return 1
	}
	return 0
}

func isUniqueError(err error) bool {
	text := strings.ToLower(err.Error())
	return strings.Contains(text, "unique") || strings.Contains(text, "constraint")
}
