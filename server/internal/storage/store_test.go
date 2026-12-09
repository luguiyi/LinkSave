package storage

import (
	"os"
	"path/filepath"
	"testing"
)

func newStore(t *testing.T) *Store {
	t.Helper()
	s, err := New(t.TempDir(), 1024)
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func TestObjectLifecycle(t *testing.T) {
	s := newStore(t)
	if created, err := s.Mkdir("GBA/abc"); err != nil || !created {
		t.Fatalf("mkdir: created=%v err=%v", created, err)
	}
	if created, err := s.Put("GBA/abc/save.state", []byte("hello")); err != nil || !created {
		t.Fatalf("put: created=%v err=%v", created, err)
	}
	data, err := s.Get("GBA/abc/save.state")
	if err != nil || string(data) != "hello" {
		t.Fatalf("get: %q err=%v", data, err)
	}
	entry, err := s.Stat("GBA/abc/save.state")
	if err != nil || entry.IsDir || entry.Size != 5 {
		t.Fatalf("stat: %+v err=%v", entry, err)
	}
	entries, err := s.List("GBA/abc")
	if err != nil || len(entries) != 1 || entries[0].Name != "save.state" {
		t.Fatalf("list: %+v err=%v", entries, err)
	}
	if _, err := s.Put("GBA/abc/save.state", []byte("world")); err != nil {
		t.Fatalf("replace: %v", err)
	}
	if data, _ := s.Get("GBA/abc/save.state"); string(data) != "world" {
		t.Fatalf("replace content = %q", data)
	}
}

func TestMoveAndDelete(t *testing.T) {
	s := newStore(t)
	if _, err := s.Mkdir("a/b"); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Put("a/b/src", []byte("x")); err != nil {
		t.Fatal(err)
	}
	if moved, err := s.Move("a/b/src", "a/b/dst", false); err != nil || !moved {
		t.Fatalf("move: %v %v", moved, err)
	}
	if _, err := s.Get("a/b/src"); err == nil || err.Status != 404 {
		t.Fatalf("source should be gone: %v", err)
	}
	if deleted, err := s.Delete("a/b/dst"); err != nil || !deleted {
		t.Fatalf("delete: %v %v", deleted, err)
	}
	if deleted, err := s.Delete("a/b/dst"); err != nil || deleted {
		t.Fatalf("second delete: %v %v", deleted, err)
	}
}

func TestMoveRefusesConflictAndTraversal(t *testing.T) {
	s := newStore(t)
	if _, err := s.Mkdir("a"); err != nil {
		t.Fatal(err)
	}
	_, _ = s.Put("a/src", []byte("x"))
	_, _ = s.Put("a/dst", []byte("y"))
	if moved, err := s.Move("a/src", "a/dst", false); err == nil || moved || err.Status != 409 {
		t.Fatalf("conflict move: moved=%v err=%v", moved, err)
	}
	if _, err := s.Get("../etc/passwd"); err == nil || err.Status != 400 {
		t.Fatalf("traversal should be rejected: %v", err)
	}
	if _, err := s.Put("/abs", []byte("x")); err == nil || err.Status != 400 {
		t.Fatalf("absolute path should be rejected: %v", err)
	}
}

func TestBodyLimit(t *testing.T) {
	s := newStore(t)
	if _, err := s.Mkdir("a"); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Put("a/big", make([]byte, 1025)); err == nil || err.Status != 413 {
		t.Fatalf("expected 413, got %v", err)
	}
}

func TestMoveOverwritesWhenRequested(t *testing.T) {
	s := newStore(t)
	if _, err := s.Mkdir("a"); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Put("a/src", []byte("new")); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Put("a/dst", []byte("old")); err != nil {
		t.Fatal(err)
	}
	if moved, err := s.Move("a/src", "a/dst", true); err != nil || !moved {
		t.Fatalf("overwrite move: %v %v", moved, err)
	}
	if data, _ := s.Get("a/dst"); string(data) != "new" {
		t.Fatalf("overwritten content = %q", data)
	}
}

func TestPutRequiresParent(t *testing.T) {
	s := newStore(t)
	if _, err := s.Put("missing/file", []byte("x")); err == nil || err.Status != 409 {
		t.Fatalf("expected conflict, got %v", err)
	}
}

func TestListMissing(t *testing.T) {
	s := newStore(t)
	if _, err := s.List("missing"); err == nil || err.Status != 404 {
		t.Fatalf("expected 404, got %v", err)
	}
	dir := filepath.Join(s.Root(), "file")
	if err := os.WriteFile(dir, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := s.List("file"); err == nil || err.Status != 409 {
		t.Fatalf("expected conflict, got %v", err)
	}
}

func TestIndexFilesAreReservedAndHidden(t *testing.T) {
	s := newStore(t)
	for _, name := range []string{IndexFileName, IndexFileName + "-wal", IndexFileName + "-shm"} {
		if err := os.WriteFile(filepath.Join(s.Root(), name), []byte("db"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(s.Root(), "layout.json"), []byte("{}"), 0o600); err != nil {
		t.Fatal(err)
	}
	entries, err := s.List("")
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if entry.Name == IndexFileName || entry.Name == IndexFileName+"-wal" || entry.Name == IndexFileName+"-shm" {
			t.Fatalf("index file leaked through List: %+v", entries)
		}
	}
	if len(entries) != 1 || entries[0].Name != "layout.json" {
		t.Fatalf("entries = %+v", entries)
	}
	for _, name := range []string{IndexFileName, IndexFileName + "-wal"} {
		if _, err := s.Get(name); err == nil || err.Status != 400 {
			t.Fatalf("Get(%q) = %v, want bad_path", name, err)
		}
		if _, err := s.Stat(name); err == nil || err.Status != 400 {
			t.Fatalf("Stat(%q) = %v, want bad_path", name, err)
		}
		if _, err := s.Delete(name); err == nil || err.Status != 400 {
			t.Fatalf("Delete(%q) = %v, want bad_path", name, err)
		}
	}
}

func TestRemoveTree(t *testing.T) {
	s := newStore(t)
	if _, err := s.Mkdir("GBA/abc/state"); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Put("GBA/abc/state/meta.json", []byte("{}")); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Put("GBA/abc/state/resume.state", []byte("x")); err != nil {
		t.Fatal(err)
	}
	if removed, err := s.RemoveTree("GBA/abc"); err != nil || !removed {
		t.Fatalf("remove tree: removed=%v err=%v", removed, err)
	}
	if _, err := s.List("GBA/abc"); err == nil || err.Status != 404 {
		t.Fatalf("tree should be gone: %v", err)
	}
	if removed, err := s.RemoveTree("GBA/abc"); err != nil || removed {
		t.Fatalf("second remove: removed=%v err=%v", removed, err)
	}
	if _, err := s.RemoveTree(""); err == nil || err.Status != 400 {
		t.Fatalf("root must not be removable: %v", err)
	}
	if _, err := s.RemoveTree("../escape"); err == nil || err.Status != 400 {
		t.Fatalf("traversal must be rejected: %v", err)
	}
}
