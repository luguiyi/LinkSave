package auth

import (
	"errors"
	"path/filepath"
	"testing"
	"time"
)

func openTestStore(t *testing.T) *Store {
	t.Helper()
	store, err := Open(filepath.Join(t.TempDir(), "users.sqlite"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	return store
}

func TestBootstrapAuthenticateAndUserLifecycle(t *testing.T) {
	store := openTestStore(t)
	admin, err := store.BootstrapAdmin("admin", "admin-pass", "local", "/data/admin")
	if err != nil {
		t.Fatal(err)
	}
	if admin.Role != RoleAdmin || !admin.Enabled || admin.LibraryID != "local" {
		t.Fatalf("admin = %+v", admin)
	}
	if _, err := store.BootstrapAdmin("admin2", "admin-pass", "local", "/data/admin"); !errors.Is(err, ErrConflict) {
		t.Fatalf("second bootstrap err = %v", err)
	}

	user, err := store.CreateUser("alice", "Alice", "alice-pass", RoleUser, "user-alice", "/data/users/alice")
	if err != nil {
		t.Fatal(err)
	}
	if user.LibraryID != "user-alice" || user.Root != "/data/users/alice" {
		t.Fatalf("user = %+v", user)
	}
	if _, err := store.CreateUser("alice", "", "alice-pass", RoleUser, "user-alice-2", "/data/users/alice2"); !errors.Is(err, ErrConflict) {
		t.Fatalf("duplicate err = %v", err)
	}
	if _, err := store.CreateUser("bad/name", "", "alice-pass", RoleUser, "x", "/data/x"); !errors.Is(err, ErrInvalid) {
		t.Fatalf("invalid username err = %v", err)
	}

	got, err := store.Authenticate("alice", "alice-pass")
	if err != nil || got.Username != "alice" || got.PasswordHash != "" {
		t.Fatalf("authenticate = %+v, %v", got, err)
	}
	if _, err := store.Authenticate("alice", "wrong"); !errors.Is(err, ErrUnauthorized) {
		t.Fatalf("wrong password err = %v", err)
	}

	if err := store.SetDisplayName("alice", "Alice 2"); err != nil {
		t.Fatal(err)
	}
	got, _ = store.Get("alice")
	if got.DisplayName != "Alice 2" {
		t.Fatalf("display name = %q", got.DisplayName)
	}
	if err := store.SetPassword("alice", "new-alice-pass"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Authenticate("alice", "new-alice-pass"); err != nil {
		t.Fatalf("new password: %v", err)
	}
	if err := store.SetEnabled("alice", false); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Authenticate("alice", "new-alice-pass"); !errors.Is(err, ErrDisabled) {
		t.Fatalf("disabled auth err = %v", err)
	}
	if err := store.SetEnabled("alice", true); err != nil {
		t.Fatal(err)
	}
}

func TestSessionsAreHashedAndRevocable(t *testing.T) {
	store := openTestStore(t)
	if _, err := store.CreateUser("alice", "Alice", "alice-pass", RoleUser, "user-alice", "/data/alice"); err != nil {
		t.Fatal(err)
	}
	store.SetSessionTTL(time.Hour)
	token, expires, err := store.CreateSession("alice")
	if err != nil {
		t.Fatal(err)
	}
	if token == "" || !expires.After(time.Now().Add(30*time.Minute)) {
		t.Fatalf("session token/expiry = %q %v", token, expires)
	}
	var stored string
	if err := store.db.QueryRow(`SELECT token_hash FROM sessions WHERE username = 'alice'`).Scan(&stored); err != nil {
		t.Fatal(err)
	}
	if stored == token || len(stored) != 64 {
		t.Fatalf("token was not hashed: %q", stored)
	}
	user, err := store.LookupSession(token)
	if err != nil || user.Username != "alice" {
		t.Fatalf("lookup = %+v, %v", user, err)
	}
	if err := store.SetPassword("alice", "reset-password"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.LookupSession(token); !errors.Is(err, ErrUnauthorized) {
		t.Fatalf("session after reset err = %v", err)
	}
}

func TestDisabledUserCannotCreateSession(t *testing.T) {
	store := openTestStore(t)
	if _, err := store.CreateUser("alice", "Alice", "alice-pass", RoleUser, "user-alice", "/data/alice"); err != nil {
		t.Fatal(err)
	}
	if err := store.SetEnabled("alice", false); err != nil {
		t.Fatal(err)
	}
	if _, _, err := store.CreateSession("alice"); !errors.Is(err, ErrDisabled) {
		t.Fatalf("disabled session err = %v", err)
	}
}

func TestLibraryIDFor(t *testing.T) {
	if got := LibraryIDFor("alice"); got != "user-alice" {
		t.Fatalf("LibraryIDFor = %q", got)
	}
}
