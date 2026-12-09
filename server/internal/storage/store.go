// Package storage implements the filesystem object store behind
// linksave-server. It is deliberately a thin store: LinkSave owns the cloud
// layout and version semantics, while the server only provides safe object I/O.
package storage

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"time"
	"unicode"
)

// Entry is one object or directory as returned by Stat/List.
type Entry struct {
	Name     string `json:"name"`
	IsDir    bool   `json:"is_dir"`
	Size     int64  `json:"size"`
	Modified string `json:"modified,omitempty"`
}

// Error carries an HTTP status and a stable machine-readable code.
type Error struct {
	Status  int
	Code    string
	Message string
}

func (e *Error) Error() string { return e.Message }

func errNotFound(msg string) *Error {
	return &Error{Status: 404, Code: "not_found", Message: msg}
}

func errConflict(msg string) *Error {
	return &Error{Status: 409, Code: "conflict", Message: msg}
}

func errBadPath(msg string) *Error {
	return &Error{Status: 400, Code: "bad_path", Message: msg}
}

func errTooLarge(msg string) *Error {
	return &Error{Status: 413, Code: "body_too_large", Message: msg}
}

func errIO(msg string) *Error {
	return &Error{Status: 500, Code: "io", Message: msg}
}

// IndexFileName is the default SQLite index file created by the server. It is
// hidden from the object API even when the executable (and therefore the index)
// lives inside the storage root.
const IndexFileName = "linksave-server.sqlite"

// Store is a root-confined filesystem object store.
type Store struct {
	root    string
	maxBody int64
}

// New opens root (creating it when needed) with a per-object body limit.
func New(root string, maxBody int64) (*Store, error) {
	if root == "" {
		return nil, errors.New("storage root is required")
	}
	absolute, err := filepath.Abs(root)
	if err != nil {
		return nil, err
	}
	if err := os.MkdirAll(absolute, 0o755); err != nil {
		return nil, err
	}
	if maxBody <= 0 {
		maxBody = 64 << 20
	}
	return &Store{root: absolute, maxBody: maxBody}, nil
}

// Root returns the absolute storage root.
func (s *Store) Root() string { return s.root }

// MaxBody returns the configured per-object limit.
func (s *Store) MaxBody() int64 { return s.maxBody }

// path validates a slash-separated relative object path and returns the
// absolute filesystem path. It rejects absolute paths, traversal, empty
// segments, control characters and paths that resolve outside the root.
func (s *Store) path(rel string) (string, *Error) {
	rel = strings.TrimSpace(rel)
	if rel == "" {
		return s.root, nil
	}
	if strings.HasPrefix(rel, "/") || strings.HasPrefix(rel, `\`) {
		return "", errBadPath("object path must be relative")
	}
	for _, r := range rel {
		if r == 0 || unicode.IsControl(r) {
			return "", errBadPath("object path contains a control character")
		}
	}
	parts := strings.Split(rel, "/")
	for _, part := range parts {
		if part == "" || part == "." || part == ".." {
			return "", errBadPath("object path contains an empty or traversal segment")
		}
		if strings.Contains(part, `\`) {
			return "", errBadPath("object path must use forward slashes")
		}
	}
	if isReservedRootName(parts[0]) {
		return "", errBadPath("object path is reserved for the server index")
	}
	joined := filepath.Join(append([]string{s.root}, parts...)...)
	within, err := filepath.Rel(s.root, joined)
	if err != nil || within == ".." || strings.HasPrefix(within, ".."+string(filepath.Separator)) {
		return "", errBadPath("object path escapes the storage root")
	}
	return joined, nil
}

// Get returns a regular file's bytes.
func (s *Store) Get(rel string) ([]byte, *Error) {
	full, bad := s.path(rel)
	if bad != nil {
		return nil, bad
	}
	info, err := os.Lstat(full)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return nil, errNotFound("object not found")
		}
		return nil, errIO(err.Error())
	}
	if info.IsDir() {
		return nil, errConflict("object is a directory")
	}
	if !info.Mode().IsRegular() {
		return nil, errBadPath("object is not a regular file")
	}
	if info.Size() > s.maxBody {
		return nil, errTooLarge(fmt.Sprintf("object exceeds the %d-byte limit", s.maxBody))
	}
	data, err := os.ReadFile(full)
	if err != nil {
		return nil, errIO(err.Error())
	}
	return data, nil
}

// Stat returns one object's metadata.
func (s *Store) Stat(rel string) (Entry, *Error) {
	full, bad := s.path(rel)
	if bad != nil {
		return Entry{}, bad
	}
	info, err := os.Lstat(full)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return Entry{}, errNotFound("object not found")
		}
		return Entry{}, errIO(err.Error())
	}
	name := filepath.Base(full)
	if full == s.root {
		name = ""
	}
	return entryFromInfo(name, info), nil
}

// List returns one directory's immediate children.
func (s *Store) List(rel string) ([]Entry, *Error) {
	full, bad := s.path(rel)
	if bad != nil {
		return nil, bad
	}
	info, err := os.Lstat(full)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return nil, errNotFound("directory not found")
		}
		return nil, errIO(err.Error())
	}
	if !info.IsDir() {
		return nil, errConflict("object is not a directory")
	}
	children, err := os.ReadDir(full)
	if err != nil {
		return nil, errIO(err.Error())
	}
	out := make([]Entry, 0, len(children))
	for _, child := range children {
		if rel == "" && isReservedRootName(child.Name()) {
			continue
		}
		childInfo, err := child.Info()
		if err != nil {
			continue
		}
		out = append(out, entryFromInfo(child.Name(), childInfo))
	}
	return out, nil
}

func isReservedRootName(name string) bool {
	if name == IndexFileName {
		return true
	}
	for _, suffix := range []string{"-wal", "-shm", "-journal"} {
		if name == IndexFileName+suffix {
			return true
		}
	}
	return false
}

// Put writes one object atomically (temp file + rename in the same directory).
func (s *Store) Put(rel string, data []byte) (created bool, e *Error) {
	if int64(len(data)) > s.maxBody {
		return false, errTooLarge(fmt.Sprintf("object exceeds the %d-byte limit", s.maxBody))
	}
	full, bad := s.path(rel)
	if bad != nil {
		return false, bad
	}
	if rel == "" {
		return false, errBadPath("cannot write the storage root")
	}
	parent := filepath.Dir(full)
	parentInfo, err := os.Stat(parent)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return false, errConflict("parent directory does not exist")
		}
		return false, errIO(err.Error())
	}
	if !parentInfo.IsDir() {
		return false, errConflict("parent is not a directory")
	}
	_, statErr := os.Lstat(full)
	created = errors.Is(statErr, fs.ErrNotExist)

	tmp, err := os.CreateTemp(parent, ".linksave-server-tmp-*")
	if err != nil {
		return false, errIO(err.Error())
	}
	tmpName := tmp.Name()
	cleanup := func() {
		_ = tmp.Close()
		_ = os.Remove(tmpName)
	}
	if _, err := tmp.Write(data); err != nil {
		cleanup()
		return false, errIO(err.Error())
	}
	if err := tmp.Sync(); err != nil {
		cleanup()
		return false, errIO(err.Error())
	}
	if err := tmp.Close(); err != nil {
		_ = os.Remove(tmpName)
		return false, errIO(err.Error())
	}
	// os.Rename replaces atomically on Unix. On Windows it refuses an existing
	// destination, so fall back to remove+rename there; the client still gets
	// the same end state and the old file is not exposed half-written.
	if err := os.Rename(tmpName, full); err != nil {
		if removeErr := os.Remove(full); removeErr == nil {
			err = os.Rename(tmpName, full)
		}
		if err != nil {
			_ = os.Remove(tmpName)
			return false, errIO(err.Error())
		}
	}
	return created, nil
}

// Delete removes one file or empty directory; false means it did not exist.
func (s *Store) Delete(rel string) (bool, *Error) {
	full, bad := s.path(rel)
	if bad != nil {
		return false, bad
	}
	if full == s.root {
		return false, errBadPath("cannot delete the storage root")
	}
	if err := os.Remove(full); err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return false, nil
		}
		return false, errIO(err.Error())
	}
	return true, nil
}

// RemoveTree deletes a file or a directory tree. The root itself is never
// removable. A symlink is removed as a link, never followed.
func (s *Store) RemoveTree(rel string) (bool, *Error) {
	full, bad := s.path(rel)
	if bad != nil {
		return false, bad
	}
	if full == s.root {
		return false, errBadPath("cannot delete the storage root")
	}
	if _, err := os.Lstat(full); err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return false, nil
		}
		return false, errIO(err.Error())
	}
	if err := os.RemoveAll(full); err != nil {
		return false, errIO(err.Error())
	}
	return true, nil
}

// Mkdir creates a directory and its parents (idempotent).
func (s *Store) Mkdir(rel string) (created bool, e *Error) {
	full, bad := s.path(rel)
	if bad != nil {
		return false, bad
	}
	if full == s.root {
		return false, nil
	}
	if info, err := os.Stat(full); err == nil {
		if !info.IsDir() {
			return false, errConflict("path exists and is not a directory")
		}
		return false, nil
	}
	if err := os.MkdirAll(full, 0o755); err != nil {
		return false, errIO(err.Error())
	}
	return true, nil
}

// Move renames one object. When overwrite is false an existing destination is a
// conflict; when true the destination is replaced. A missing destination parent
// is a conflict. Cross-device renames fall back to copy.
func (s *Store) Move(from, to string, overwrite bool) (moved bool, e *Error) {
	if from == "" || to == "" {
		return false, errBadPath("move paths must not be empty")
	}
	src, bad := s.path(from)
	if bad != nil {
		return false, bad
	}
	dst, bad := s.path(to)
	if bad != nil {
		return false, bad
	}
	srcInfo, err := os.Lstat(src)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return false, errNotFound("source object not found")
		}
		return false, errIO(err.Error())
	}
	if srcInfo.IsDir() {
		return false, errBadPath("directories cannot be moved through this API")
	}
	if _, err := os.Lstat(dst); err == nil {
		if !overwrite {
			return false, errConflict("destination already exists")
		}
		if err := os.Remove(dst); err != nil {
			return false, errIO(err.Error())
		}
	}
	parentInfo, err := os.Stat(filepath.Dir(dst))
	if err != nil || !parentInfo.IsDir() {
		return false, errConflict("destination parent does not exist")
	}
	if err := os.Rename(src, dst); err == nil {
		return true, nil
	}
	// Cross-device (or Windows rename) fallback: copy to a temp file in the
	// destination directory, sync it, then rename it into place.
	data, readErr := os.ReadFile(src)
	if readErr != nil {
		return false, errIO(readErr.Error())
	}
	if _, putErr := s.Put(to, data); putErr != nil {
		return false, putErr
	}
	if removeErr := os.Remove(src); removeErr != nil {
		return false, errIO(removeErr.Error())
	}
	return true, nil
}

// MoveTree renames a file or directory tree. The destination parent must
// already exist. Unlike Move it is intentionally allowed to move directories;
// the web console's hidden trash uses it.
func (s *Store) MoveTree(from, to string, overwrite bool) (bool, *Error) {
	if from == "" || to == "" {
		return false, errBadPath("move paths must not be empty")
	}
	src, bad := s.path(from)
	if bad != nil {
		return false, bad
	}
	dst, bad := s.path(to)
	if bad != nil {
		return false, bad
	}
	if src == s.root || dst == s.root {
		return false, errBadPath("cannot move the storage root")
	}
	if _, err := os.Lstat(src); err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return false, errNotFound("source object not found")
		}
		return false, errIO(err.Error())
	}
	if _, err := os.Lstat(dst); err == nil {
		if !overwrite {
			return false, errConflict("destination already exists")
		}
		if err := os.RemoveAll(dst); err != nil {
			return false, errIO(err.Error())
		}
	}
	parentInfo, err := os.Stat(filepath.Dir(dst))
	if err != nil || !parentInfo.IsDir() {
		return false, errConflict("destination parent does not exist")
	}
	if err := os.Rename(src, dst); err != nil {
		return false, errIO(err.Error())
	}
	return true, nil
}

func entryFromInfo(name string, info fs.FileInfo) Entry {
	return Entry{
		Name:     name,
		IsDir:    info.IsDir(),
		Size:     info.Size(),
		Modified: info.ModTime().UTC().Format(time.RFC3339Nano),
	}
}

// CopyFile is a small helper used by tests and the cross-device move path.
func CopyFile(src, dst string, mode fs.FileMode) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.OpenFile(dst, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, mode)
	if err != nil {
		return err
	}
	if _, err := io.Copy(out, in); err != nil {
		_ = out.Close()
		return err
	}
	return out.Close()
}
