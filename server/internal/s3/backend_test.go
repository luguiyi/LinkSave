package s3

import (
	"bytes"
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestGetListStatBasic(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "/linksave/")
	if b.Root() != "s3://test-bucket/linksave" {
		t.Fatalf("root = %q", b.Root())
	}
	if strings.Contains(b.Root(), m.accessKey) || strings.Contains(b.Root(), m.secretKey) {
		t.Fatalf("root leaks credentials: %q", b.Root())
	}
	if b.MaxBody() != 1<<20 {
		t.Fatalf("maxBody = %d", b.MaxBody())
	}

	layout := []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)
	if created, err := b.Put("layout.json", layout); err != nil || !created {
		t.Fatalf("put layout created=%v err=%v", created, err)
	}
	meta := []byte(`{"schema":2}`)
	if created, err := b.Put("GBA/abc/meta.json", meta); err != nil || !created {
		t.Fatalf("put meta created=%v err=%v", created, err)
	}
	specialName := "中文 空格+%().txt"
	special := []byte{0x00, 0x01, 0xfe, 0xff, 'x'}
	if created, err := b.Put(specialName, special); err != nil || !created {
		t.Fatalf("put special created=%v err=%v", created, err)
	}

	got, err := b.Get("layout.json")
	if err != nil || !bytes.Equal(got, layout) {
		t.Fatalf("get layout = %q err=%v", got, err)
	}
	if got, err := b.Get("GBA/abc/meta.json"); err != nil || !bytes.Equal(got, meta) {
		t.Fatalf("get meta = %q err=%v", got, err)
	}
	if got, err := b.Get(specialName); err != nil || !bytes.Equal(got, special) {
		t.Fatalf("get special = %x err=%v", got, err)
	}

	entries, err := b.List("")
	if err != nil {
		t.Fatalf("list root: %v", err)
	}
	if len(entries) != 3 {
		t.Fatalf("root entries = %+v", entries)
	}
	found := map[string]int{}
	for i, entry := range entries {
		found[entry.Name] = i
	}
	gba, ok := found["GBA"]
	if !ok || !entries[gba].IsDir {
		t.Fatalf("missing GBA directory in %+v", entries)
	}
	layoutIndex, ok := found["layout.json"]
	if !ok || entries[layoutIndex].IsDir || entries[layoutIndex].Size != int64(len(layout)) || entries[layoutIndex].Modified == "" {
		t.Fatalf("layout entry = %+v", entries[layoutIndex])
	}
	if _, ok := found[specialName]; !ok {
		t.Fatalf("special file missing from %+v", entries)
	}

	children, err := b.List("GBA/abc")
	if err != nil || len(children) != 1 || children[0].Name != "meta.json" || children[0].IsDir {
		t.Fatalf("list unit = %+v err=%v", children, err)
	}

	stat, err := b.Stat("layout.json")
	if err != nil || stat.IsDir || stat.Name != "layout.json" || stat.Size != int64(len(layout)) || stat.Modified == "" {
		t.Fatalf("stat layout = %+v err=%v", stat, err)
	}
	dirStat, err := b.Stat("GBA/abc")
	if err != nil || !dirStat.IsDir || dirStat.Name != "abc" {
		t.Fatalf("stat dir = %+v err=%v", dirStat, err)
	}
	rootStat, err := b.Stat("")
	if err != nil || !rootStat.IsDir {
		t.Fatalf("stat root = %+v err=%v", rootStat, err)
	}

	if _, err := b.Get("missing.json"); err == nil || err.Status != 404 || err.Code != "not_found" {
		t.Fatalf("missing get err = %+v", err)
	}
	if _, err := b.List("missing-dir"); err == nil || err.Status != 404 || err.Code != "not_found" {
		t.Fatalf("missing list err = %+v", err)
	}
	if _, err := b.Stat("missing-dir"); err == nil || err.Status != 404 || err.Code != "not_found" {
		t.Fatalf("missing stat err = %+v", err)
	}
	if _, err := b.Stat("GBA/abc/meta.json"); err != nil {
		t.Fatalf("stat file: %v", err)
	}

	badPaths := []string{"../x", "/abs", "a//b", `a\b`, "a/../b", "a\x00b", "a/"}
	for _, rel := range badPaths {
		if _, err := b.Get(rel); err == nil || err.Status != 400 || err.Code != "bad_path" {
			t.Errorf("Get(%q) err = %+v", rel, err)
		}
		if _, err := b.Put(rel, []byte("x")); err == nil || err.Status != 400 || err.Code != "bad_path" {
			t.Errorf("Put(%q) err = %+v", rel, err)
		}
		if _, err := b.List(rel); err == nil || err.Status != 400 || err.Code != "bad_path" {
			t.Errorf("List(%q) err = %+v", rel, err)
		}
	}
	if _, err := b.Put("", []byte("x")); err == nil || err.Status != 400 || err.Code != "bad_path" {
		t.Fatalf("Put root err = %+v", err)
	}
	if _, err := b.Get(""); err == nil || err.Status != 400 || err.Code != "bad_path" {
		t.Fatalf("Get root err = %+v", err)
	}
	if _, err := b.RemoveTree(""); err == nil || err.Status != 400 || err.Code != "bad_path" {
		t.Fatalf("RemoveTree root err = %+v", err)
	}
	if err := b.HeadBucket(context.Background()); err != nil {
		t.Fatalf("HeadBucket: %v", err)
	}
}

func TestListPaginationMarkersAndSpecialNames(t *testing.T) {
	m := newMockS3(t)
	m.pageSize = 2
	b := m.backend(t, "linksave")

	rootFiles := map[string][]byte{
		"alpha.txt":     []byte("a"),
		"beta.txt":      []byte("bb"),
		"中文 空格+%().txt": []byte("unicode"),
	}
	for name, data := range rootFiles {
		if _, err := b.Put(name, data); err != nil {
			t.Fatalf("put %s: %v", name, err)
		}
	}
	if _, err := b.Mkdir("空目录"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Mkdir("dir/sub"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("dir/a.txt", []byte("inside")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("zeta/leaf.txt", []byte("leaf")); err != nil {
		t.Fatal(err)
	}
	// A stray root marker object at the prefix itself must be filtered too.
	m.putRaw("linksave/", []byte{})

	entries, err := b.List("")
	if err != nil {
		t.Fatalf("list root: %v", err)
	}
	if len(entries) != 6 {
		t.Fatalf("entries (%d) = %+v", len(entries), entries)
	}
	byName := map[string]struct {
		dir  bool
		size int64
	}{}
	for _, entry := range entries {
		if strings.HasSuffix(entry.Name, "/") || entry.Name == "" || entry.Name == "linksave" {
			t.Fatalf("invalid entry name in %+v", entries)
		}
		byName[entry.Name] = struct {
			dir  bool
			size int64
		}{entry.IsDir, entry.Size}
	}
	for name, data := range rootFiles {
		got, ok := byName[name]
		if !ok || got.dir || got.size != int64(len(data)) {
			t.Errorf("file entry %q = %+v ok=%v", name, got, ok)
		}
	}
	for _, dir := range []string{"空目录", "dir", "zeta"} {
		got, ok := byName[dir]
		if !ok || !got.dir {
			t.Errorf("directory entry %q = %+v ok=%v", dir, got, ok)
		}
	}
	if _, ok := byName["linksave"]; ok {
		t.Fatal("prefix marker must not be listed")
	}

	dirEntries, err := b.List("dir")
	if err != nil || len(dirEntries) != 2 {
		t.Fatalf("list dir = %+v err=%v", dirEntries, err)
	}
	if dirEntries[0].Name != "a.txt" || dirEntries[0].IsDir || dirEntries[1].Name != "sub" || !dirEntries[1].IsDir {
		t.Fatalf("dir entries = %+v", dirEntries)
	}

	emptyEntries, err := b.List("空目录")
	if err != nil {
		t.Fatalf("list empty dir: %v", err)
	}
	if emptyEntries == nil || len(emptyEntries) != 0 {
		t.Fatalf("empty dir entries = %#v", emptyEntries)
	}

	lines := m.requestLines()
	paged := false
	for _, line := range lines {
		if strings.Contains(line, "continuation-token=") {
			paged = true
			break
		}
	}
	if !paged {
		t.Fatalf("expected paginated list requests, got %v", lines)
	}
}

func TestMaxBody(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")
	b.maxBody = 5

	if _, err := b.Put("big.bin", []byte("123456")); err == nil || err.Status != 413 || err.Code != "body_too_large" {
		t.Fatalf("put too large err = %+v", err)
	}
	m.putRaw("linksave/big.bin", []byte("0123456789"))
	if _, err := b.Get("big.bin"); err == nil || err.Status != 413 || err.Code != "body_too_large" {
		t.Fatalf("get too large err = %+v", err)
	}
	if created, err := b.Put("exact.bin", []byte("12345")); err != nil || !created {
		t.Fatalf("put exact created=%v err=%v", created, err)
	}
	if data, err := b.Get("exact.bin"); err != nil || string(data) != "12345" {
		t.Fatalf("get exact = %q err=%v", data, err)
	}
}

func TestPutCreatedOverwriteEmptyAndBinary(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")

	if created, err := b.Put("a.txt", []byte("one")); err != nil || !created {
		t.Fatalf("first put created=%v err=%v", created, err)
	}
	if created, err := b.Put("a.txt", []byte("two-longer")); err != nil || created {
		t.Fatalf("overwrite put created=%v err=%v", created, err)
	}
	if data, err := b.Get("a.txt"); err != nil || string(data) != "two-longer" {
		t.Fatalf("get overwritten = %q err=%v", data, err)
	}
	if created, err := b.Put("empty.bin", []byte{}); err != nil || !created {
		t.Fatalf("empty put created=%v err=%v", created, err)
	}
	if data, err := b.Get("empty.bin"); err != nil || len(data) != 0 {
		t.Fatalf("get empty = %v err=%v", data, err)
	}
	binary := []byte{0x00, 0xff, 0x80, 0x7f, 0x01}
	if created, err := b.Put("nested/dir/bin.dat", binary); err != nil || !created {
		t.Fatalf("binary put created=%v err=%v", created, err)
	}
	if data, err := b.Get("nested/dir/bin.dat"); err != nil || !bytes.Equal(data, binary) {
		t.Fatalf("get binary = %x err=%v", data, err)
	}

	// The first put must HEAD before PUT to determine created.
	var sequence []string
	for _, line := range m.requestLines() {
		if strings.Contains(line, "/linksave/a.txt") && !strings.Contains(line, "list-type") {
			sequence = append(sequence, strings.Fields(line)[0])
		}
	}
	if len(sequence) < 3 || sequence[0] != "HEAD" || sequence[1] != "PUT" || sequence[2] != "HEAD" || sequence[3] != "PUT" {
		t.Fatalf("put request sequence = %v", sequence)
	}
}

func TestMkdirIdempotentAndEmptyVisible(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")

	created, err := b.Mkdir("a/b/c")
	if err != nil || !created {
		t.Fatalf("mkdir created=%v err=%v", created, err)
	}
	for _, key := range []string{"linksave/a/", "linksave/a/b/", "linksave/a/b/c/"} {
		data, ok := m.getRaw(key)
		if !ok || len(data) != 0 {
			t.Fatalf("marker %q missing or non-empty: data=%v ok=%v", key, data, ok)
		}
	}
	if created, err := b.Mkdir("a/b/c"); err != nil || created {
		t.Fatalf("second mkdir created=%v err=%v", created, err)
	}
	if created, err := b.Mkdir("a/b"); err != nil || created {
		t.Fatalf("parent mkdir created=%v err=%v", created, err)
	}
	if created, err := b.Mkdir("fresh"); err != nil || !created {
		t.Fatalf("fresh mkdir created=%v err=%v", created, err)
	}
	if created, err := b.Mkdir(""); err != nil || created {
		t.Fatalf("root mkdir created=%v err=%v", created, err)
	}

	entries, err := b.List("a")
	if err != nil || len(entries) != 1 || entries[0].Name != "b" || !entries[0].IsDir {
		t.Fatalf("list a = %+v err=%v", entries, err)
	}
	entries, err = b.List("a/b/c")
	if err != nil || len(entries) != 0 {
		t.Fatalf("list empty a/b/c = %+v err=%v", entries, err)
	}
	stat, err := b.Stat("a/b/c")
	if err != nil || !stat.IsDir || stat.Name != "c" {
		t.Fatalf("stat a/b/c = %+v err=%v", stat, err)
	}

	if _, err := b.Put("file.txt", []byte("x")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Mkdir("file.txt"); err == nil || err.Status != 409 || err.Code != "conflict" {
		t.Fatalf("mkdir over file err = %+v", err)
	}
}

func TestMoveOverwriteConflictMissingAndResume(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")

	if _, err := b.Put("src/存档 1+%.txt", []byte("source-data")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("dst/name.txt", []byte("old-data")); err != nil {
		t.Fatal(err)
	}
	moved, err := b.Move("src/存档 1+%.txt", "dst/name.txt", false)
	if moved {
		t.Fatal("conflicting move must not report moved")
	}
	if err == nil || err.Status != 409 || err.Code != "conflict" {
		t.Fatalf("conflict err = %+v", err)
	}
	if data, _ := b.Get("dst/name.txt"); string(data) != "old-data" {
		t.Fatalf("destination changed on conflict: %q", data)
	}
	if data, getErr := b.Get("src/存档 1+%.txt"); getErr != nil || string(data) != "source-data" {
		t.Fatalf("source changed on conflict: %q err=%v", data, getErr)
	}

	moved, err = b.Move("src/存档 1+%.txt", "dst/name.txt", true)
	if err != nil || !moved {
		t.Fatalf("overwrite move moved=%v err=%+v", moved, err)
	}
	if data, getErr := b.Get("dst/name.txt"); getErr != nil || string(data) != "source-data" {
		t.Fatalf("destination after move = %q err=%v", data, getErr)
	}
	if _, getErr := b.Get("src/存档 1+%.txt"); getErr == nil || getErr.Status != 404 {
		t.Fatalf("source after move err = %+v", getErr)
	}

	if _, err := b.Put("orig/file(1)+%.bin", []byte("bin-payload")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.Move("orig/file(1)+%.bin", "moved/新 名(2)+%.bin", false); err != nil || !moved {
		t.Fatalf("special move moved=%v err=%+v", moved, err)
	}
	if data, getErr := b.Get("moved/新 名(2)+%.bin"); getErr != nil || string(data) != "bin-payload" {
		t.Fatalf("special destination = %q err=%v", data, getErr)
	}
	if _, ok := m.getRaw("linksave/orig/file(1)+%.bin"); ok {
		t.Fatal("special source still exists")
	}

	if moved, err := b.Move("missing.txt", "other.txt", false); err != nil || moved {
		t.Fatalf("missing source move moved=%v err=%+v", moved, err)
	}
	if _, ok := m.getRaw("linksave/other.txt"); ok {
		t.Fatal("moving a missing source must not create destination")
	}

	// Moving a file over an existing directory prefix is a conflict.
	if _, err := b.Put("dir/inside.txt", []byte("x")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("file.txt", []byte("file")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.Move("file.txt", "dir", true); err == nil || moved || err.Status != 409 || err.Code != "conflict" {
		t.Fatalf("move onto dir moved=%v err=%+v", moved, err)
	}
	if _, err := b.Get("file.txt"); err != nil {
		t.Fatalf("file must survive conflict: %v", err)
	}

	// Copy succeeds, DELETE fails, then retry must finish the move.
	if _, err := b.Put("resume.txt", []byte("resume-data")); err != nil {
		t.Fatal(err)
	}
	m.failDeleteForever("linksave/resume.txt")
	moved, err = b.Move("resume.txt", "resumed.txt", false)
	if err == nil || moved || err.Status != 500 || err.Code != "io" {
		t.Fatalf("failed delete move moved=%v err=%+v", moved, err)
	}
	if data, getErr := b.Get("resumed.txt"); getErr != nil || string(data) != "resume-data" {
		t.Fatalf("destination after partial move = %q err=%v", data, getErr)
	}
	if _, getErr := b.Get("resume.txt"); getErr != nil {
		t.Fatalf("source should still exist before retry: %v", getErr)
	}
	m.clearFailures()
	moved, err = b.Move("resume.txt", "resumed.txt", false)
	if err != nil || !moved {
		t.Fatalf("resume move moved=%v err=%+v", moved, err)
	}
	if _, getErr := b.Get("resume.txt"); getErr == nil || getErr.Status != 404 {
		t.Fatalf("source after resumed move err = %+v", getErr)
	}
	if data, getErr := b.Get("resumed.txt"); getErr != nil || string(data) != "resume-data" {
		t.Fatalf("destination after resumed move = %q err=%v", data, getErr)
	}

	// A fresh call with overwrite=false must conflict even when the existing
	// destination happens to have identical content (no pending retry exists).
	if _, err := b.Put("same-src.txt", []byte("identical")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("same-dst.txt", []byte("identical")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.Move("same-src.txt", "same-dst.txt", false); moved || err == nil || err.Status != 409 || err.Code != "conflict" {
		t.Fatalf("identical fresh destination move moved=%v err=%+v", moved, err)
	}
	if _, getErr := b.Get("same-src.txt"); getErr != nil {
		t.Fatalf("identical conflict must keep source: %v", getErr)
	}
}

func seedGameTree(t *testing.T, b *Backend) {
	t.Helper()
	if _, err := b.Mkdir("games/GBA/sha/state"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/GBA/sha/meta.json", []byte(`{"schema":2,"game":"测试游戏"}`)); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/GBA/sha/state/slot 1+.sav", []byte("slot-data")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Mkdir("games/GBA/sha/empty"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/GBA/other.txt", []byte("sibling")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Mkdir("trash/GBA"); err != nil {
		t.Fatal(err)
	}
}

func TestMoveTreeWholeTree(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")
	seedGameTree(t, b)

	moved, err := b.MoveTree("games/GBA/sha", "trash/GBA/sha", false)
	if err != nil || !moved {
		t.Fatalf("MoveTree moved=%v err=%+v", moved, err)
	}
	for _, key := range m.keys() {
		if strings.HasPrefix(key, "linksave/games/GBA/sha/") {
			t.Fatalf("source key remains after MoveTree: %q", key)
		}
	}
	if data, getErr := b.Get("games/GBA/other.txt"); getErr != nil || string(data) != "sibling" {
		t.Fatalf("sibling affected: data=%q err=%v", data, getErr)
	}
	if data, getErr := b.Get("trash/GBA/sha/meta.json"); getErr != nil || !strings.Contains(string(data), "测试游戏") {
		t.Fatalf("destination meta = %q err=%v", data, getErr)
	}
	if data, getErr := b.Get("trash/GBA/sha/state/slot 1+.sav"); getErr != nil || string(data) != "slot-data" {
		t.Fatalf("destination slot = %q err=%v", data, getErr)
	}
	if data, ok := m.getRaw("linksave/trash/GBA/sha/"); !ok || len(data) != 0 {
		t.Fatalf("destination root marker missing: ok=%v", ok)
	}
	if data, ok := m.getRaw("linksave/trash/GBA/sha/empty/"); !ok || len(data) != 0 {
		t.Fatalf("destination empty dir marker missing: ok=%v", ok)
	}
	entries, listErr := b.List("trash/GBA/sha")
	if listErr != nil || len(entries) != 3 {
		t.Fatalf("destination list = %+v err=%v", entries, listErr)
	}
	emptyEntries, listErr := b.List("trash/GBA/sha/empty")
	if listErr != nil || len(emptyEntries) != 0 {
		t.Fatalf("destination empty dir list = %+v err=%v", emptyEntries, listErr)
	}
	if _, getErr := b.Get("games/GBA/sha/meta.json"); getErr == nil || getErr.Status != 404 {
		t.Fatalf("source meta after move err = %+v", getErr)
	}

	if moved, err := b.MoveTree("does/not/exist", "elsewhere", false); err != nil || moved {
		t.Fatalf("missing MoveTree moved=%v err=%+v", moved, err)
	}
}

func TestMoveTreeConflictOverwriteAndStaleRemoval(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")

	// Conflict with same relative key, different content.
	if _, err := b.Put("cf/src/a.txt", []byte("new")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("cf/dst/a.txt", []byte("old")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("cf/dst/extra.txt", []byte("extra")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.MoveTree("cf/src", "cf/dst", false); moved || err == nil || err.Status != 409 || err.Code != "conflict" {
		t.Fatalf("conflicting MoveTree moved=%v err=%+v", moved, err)
	}
	if data, _ := b.Get("cf/src/a.txt"); string(data) != "new" {
		t.Fatalf("source changed on conflict: %q", data)
	}
	if data, _ := b.Get("cf/dst/a.txt"); string(data) != "old" {
		t.Fatalf("destination changed on conflict: %q", data)
	}

	// Extra unrelated destination object alone must also conflict.
	if _, err := b.Put("cf2/src/a.txt", []byte("new")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("cf2/dst/extra.txt", []byte("extra")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.MoveTree("cf2/src", "cf2/dst", false); moved || err == nil || err.Status != 409 {
		t.Fatalf("extra-destination MoveTree moved=%v err=%+v", moved, err)
	}
	if _, getErr := b.Get("cf2/dst/a.txt"); getErr == nil || getErr.Status != 404 {
		t.Fatalf("conflicting move must not copy before preflight: %v", getErr)
	}
	if _, getErr := b.Get("cf2/src/a.txt"); getErr != nil {
		t.Fatalf("source must survive extra conflict: %v", getErr)
	}

	// A fresh overwrite=false call must conflict even with identical content.
	if _, err := b.Put("cf3/src/a.txt", []byte("same")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("cf3/dst/a.txt", []byte("same")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.MoveTree("cf3/src", "cf3/dst", false); moved || err == nil || err.Status != 409 || err.Code != "conflict" {
		t.Fatalf("identical destination MoveTree moved=%v err=%+v", moved, err)
	}
	if _, getErr := b.Get("cf3/src/a.txt"); getErr != nil {
		t.Fatalf("identical conflict must keep MoveTree source: %v", getErr)
	}

	// Overwrite replaces conflicting keys and removes stale destination keys.
	if _, err := b.Put("ov/src/a.txt", []byte("new-a")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("ov/src/sub/b.txt", []byte("new-b")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("ov/dst/a.txt", []byte("old-a")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("ov/dst/stale.txt", []byte("stale")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("ov/dst/sub/old.txt", []byte("old-sub")); err != nil {
		t.Fatal(err)
	}
	if moved, err := b.MoveTree("ov/src", "ov/dst", true); err != nil || !moved {
		t.Fatalf("overwrite MoveTree moved=%v err=%+v", moved, err)
	}
	if data, _ := b.Get("ov/dst/a.txt"); string(data) != "new-a" {
		t.Fatalf("overwritten a = %q", data)
	}
	if data, _ := b.Get("ov/dst/sub/b.txt"); string(data) != "new-b" {
		t.Fatalf("copied b = %q", data)
	}
	for _, gone := range []string{"ov/dst/stale.txt", "ov/dst/sub/old.txt", "ov/src/a.txt", "ov/src/sub/b.txt"} {
		if _, getErr := b.Get(gone); getErr == nil || getErr.Status != 404 {
			t.Errorf("%s should be gone, err=%+v", gone, getErr)
		}
	}

	if moved, err := b.MoveTree("ov/src", "ov/other", false); err != nil || moved {
		t.Fatalf("missing overwrite source moved=%v err=%+v", moved, err)
	}
}

func TestMoveTreePartialCopyFailureRetry(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")
	for _, name := range []string{"a.txt", "b.txt", "c.txt"} {
		if _, err := b.Put("pc/src/"+name, []byte("data-"+name)); err != nil {
			t.Fatal(err)
		}
	}
	m.failCopyForever("linksave/pc/src/b.txt")
	if moved, err := b.MoveTree("pc/src", "pc/dst", false); moved || err == nil || err.Status != 500 || err.Code != "io" {
		t.Fatalf("failed copy MoveTree moved=%v err=%+v", moved, err)
	}
	for _, name := range []string{"a.txt", "b.txt", "c.txt"} {
		if _, getErr := b.Get("pc/src/" + name); getErr != nil {
			t.Fatalf("source %s must survive failed copy: %v", name, getErr)
		}
	}
	m.clearFailures()
	if moved, err := b.MoveTree("pc/src", "pc/dst", false); err != nil || !moved {
		t.Fatalf("retry MoveTree moved=%v err=%+v", moved, err)
	}
	for _, name := range []string{"a.txt", "b.txt", "c.txt"} {
		if data, getErr := b.Get("pc/dst/" + name); getErr != nil || string(data) != "data-"+name {
			t.Fatalf("destination %s = %q err=%v", name, data, getErr)
		}
		if _, getErr := b.Get("pc/src/" + name); getErr == nil || getErr.Status != 404 {
			t.Fatalf("source %s after retry err=%+v", name, getErr)
		}
	}
}

func TestMoveTreePartialDeleteFailureRetry(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")
	for _, name := range []string{"a.txt", "b.txt", "c.txt", "d.txt"} {
		if _, err := b.Put("pd/src/"+name, []byte("data-"+name)); err != nil {
			t.Fatal(err)
		}
	}
	m.failDeleteForever("linksave/pd/src/b.txt")
	if moved, err := b.MoveTree("pd/src", "pd/dst", false); moved || err == nil || err.Status != 500 {
		t.Fatalf("failed delete MoveTree moved=%v err=%+v", moved, err)
	}
	// a.txt was deleted before b.txt failed; b/c/d remain in source, all four
	// copies exist in destination.
	if _, getErr := b.Get("pd/src/a.txt"); getErr == nil || getErr.Status != 404 {
		t.Fatalf("a.txt should have been deleted before failure: %+v", getErr)
	}
	for _, name := range []string{"b.txt", "c.txt", "d.txt"} {
		if _, getErr := b.Get("pd/src/" + name); getErr != nil {
			t.Fatalf("source %s must remain: %v", name, getErr)
		}
	}
	m.clearFailures()
	if moved, err := b.MoveTree("pd/src", "pd/dst", false); err != nil || !moved {
		t.Fatalf("same-backend retry moved=%v err=%+v", moved, err)
	}
	for _, name := range []string{"a.txt", "b.txt", "c.txt", "d.txt"} {
		if data, getErr := b.Get("pd/dst/" + name); getErr != nil || string(data) != "data-"+name {
			t.Fatalf("destination %s = %q err=%v", name, data, getErr)
		}
		if _, getErr := b.Get("pd/src/" + name); getErr == nil || getErr.Status != 404 {
			t.Fatalf("source %s after retry err=%+v", name, getErr)
		}
	}

}

func TestRemoveTree(t *testing.T) {
	m := newMockS3(t)
	m.pageSize = 2
	b := m.backend(t, "linksave")
	if _, err := b.Mkdir("games/tree/sub"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/tree/a.txt", []byte("a")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/tree/sub/b.txt", []byte("b")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Mkdir("games/tree/empty"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/tree2/keep.txt", []byte("tree2")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("games/keep.txt", []byte("keep")); err != nil {
		t.Fatal(err)
	}
	removed, err := b.RemoveTree("games/tree")
	if err != nil || !removed {
		t.Fatalf("RemoveTree removed=%v err=%+v", removed, err)
	}
	for _, key := range m.keys() {
		if strings.HasPrefix(key, "linksave/games/tree/") {
			t.Fatalf("key remains after RemoveTree: %q", key)
		}
	}
	for _, key := range []string{"linksave/games/tree2/keep.txt", "linksave/games/keep.txt"} {
		if _, ok := m.getRaw(key); !ok {
			t.Fatalf("sibling removed unexpectedly: %q", key)
		}
	}
	if removed, err := b.RemoveTree("games/tree"); err != nil || removed {
		t.Fatalf("second RemoveTree removed=%v err=%+v", removed, err)
	}
	if removed, err := b.RemoveTree("games/keep.txt"); err != nil || !removed {
		t.Fatalf("file RemoveTree removed=%v err=%+v", removed, err)
	}
	if _, getErr := b.Get("games/keep.txt"); getErr == nil || getErr.Status != 404 {
		t.Fatalf("file still exists: %+v", getErr)
	}
	if removed, err := b.RemoveTree("games/keep.txt"); err != nil || removed {
		t.Fatalf("second file RemoveTree removed=%v err=%+v", removed, err)
	}
}

func TestRemoveTreeBatchFallback(t *testing.T) {
	m := newMockS3(t)
	m.batchUnsupported = true
	b := m.backend(t, "linksave")
	if _, err := b.Mkdir("tree/sub"); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("tree/a.txt", []byte("a")); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Put("tree/sub/b.txt", []byte("b")); err != nil {
		t.Fatal(err)
	}
	removed, err := b.RemoveTree("tree")
	if err != nil || !removed {
		t.Fatalf("fallback RemoveTree removed=%v err=%+v", removed, err)
	}
	if keys := m.keys(); len(keys) != 0 {
		t.Fatalf("keys remain after fallback delete: %v", keys)
	}
	postCount, deleteCount := 0, 0
	for _, line := range m.requestLines() {
		if strings.HasPrefix(line, "POST /test-bucket?") {
			postCount++
		}
		if strings.HasPrefix(line, "DELETE /test-bucket/linksave/tree") {
			deleteCount++
		}
	}
	if postCount == 0 || deleteCount < 4 {
		t.Fatalf("expected DeleteObjects attempt and per-key fallback; post=%d delete=%d lines=%v", postCount, deleteCount, m.requestLines())
	}
}

func TestRemoveTreeBatchesOverThousandKeys(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")
	for i := 0; i < 1005; i++ {
		m.putRaw(fmt.Sprintf("linksave/bulk/k%04d.txt", i), []byte("x"))
	}
	removed, err := b.RemoveTree("bulk")
	if err != nil || !removed {
		t.Fatalf("bulk RemoveTree removed=%v err=%+v", removed, err)
	}
	if keys := m.keys(); len(keys) != 0 {
		t.Fatalf("bulk delete left %d keys", len(keys))
	}
	postCount := 0
	for _, line := range m.requestLines() {
		if strings.HasPrefix(line, "POST /test-bucket?") {
			postCount++
		}
	}
	if postCount != 2 {
		t.Fatalf("expected 2 DeleteObjects batches, got %d; lines=%v", postCount, m.requestLines())
	}
}

func newCustomBackend(t *testing.T, handler http.HandlerFunc, mutate func(*Backend)) (*Backend, *httptest.Server) {
	t.Helper()
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	b, err := New(Config{
		Endpoint: server.URL, Region: "us-east-1", Bucket: "test-bucket",
		Prefix: "linksave", AccessKey: "AKIAEXAMPLEACCESSKEY",
		SecretKey: "super-secret-key-value", SessionToken: "super-secret-token-value",
		PathStyle: "on", Timeout: 100 * time.Millisecond, MaxBody: 1 << 20,
	})
	if err != nil {
		t.Fatal(err)
	}
	b.retryBase = time.Millisecond
	b.maxRetryWait = 5 * time.Millisecond
	b.maxAttempts = 2
	if mutate != nil {
		mutate(b)
	}
	return b, server
}

func TestErrorMappingAndSanitization(t *testing.T) {
	cases := []struct {
		name       string
		status     int
		body       string
		header     map[string]string
		wantStatus int
		wantCode   string
		wantSub    string
		forbidSub  []string
	}{
		{
			name: "signature mismatch", status: 403,
			body:       `<Error><Code>SignatureDoesNotMatch</Code><Message>bad secret super-secret-key-value token super-secret-token-value Signature=deadbeef</Message></Error>`,
			wantStatus: 403, wantCode: "auth", wantSub: "authentication failed",
			forbidSub: []string{"super-secret-key-value", "super-secret-token-value", "deadbeef", "Signature=dead"},
		},
		{
			name: "access denied", status: 403,
			body:       `<Error><Code>AccessDenied</Code><Message>denied for super-secret-key-value</Message></Error>`,
			wantStatus: 403, wantCode: "forbidden",
			forbidSub: []string{"super-secret-key-value", "super-secret-token-value"},
		},
		{
			name: "invalid access key", status: 401,
			body:       `<Error><Code>InvalidAccessKeyId</Code><Message>unknown key</Message></Error>`,
			wantStatus: 403, wantCode: "auth", wantSub: "authentication failed",
		},
		{
			name: "no such key", status: 404,
			body:       `<Error><Code>NoSuchKey</Code><Message>The specified key does not exist.</Message></Error>`,
			wantStatus: 404, wantCode: "not_found", wantSub: "not found",
		},
		{
			name: "no such bucket", status: 404,
			body:       `<Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist.</Message></Error>`,
			wantStatus: 404, wantCode: "not_found", wantSub: "bucket",
		},
		{
			name: "permanent redirect region", status: 301,
			body:       `<Error><Code>PermanentRedirect</Code><Message>use another region</Message></Error>`,
			header:     map[string]string{"x-amz-bucket-region": "us-west-2"},
			wantStatus: 500, wantCode: "io", wantSub: "us-west-2",
			forbidSub: []string{"super-secret-key-value", "super-secret-token-value"},
		},
		{
			name: "authorization header malformed region", status: 400,
			body:       `<Error><Code>AuthorizationHeaderMalformed</Code><Message>wrong region</Message></Error>`,
			header:     map[string]string{"x-amz-bucket-region": "eu-west-1"},
			wantStatus: 500, wantCode: "io", wantSub: "eu-west-1",
		},
		{
			name: "generic bad request sanitized", status: 400,
			body:       `<Error><Code>InvalidRequest</Code><Message>oops super-secret-key-value super-secret-token-value Signature=deadbeef</Message></Error>`,
			wantStatus: 500, wantCode: "io", wantSub: "InvalidRequest",
			forbidSub: []string{"super-secret-key-value", "super-secret-token-value", "deadbeef"},
		},
		{
			name: "entity too large", status: 413,
			body:       `<Error><Code>EntityTooLarge</Code><Message>too big</Message></Error>`,
			wantStatus: 413, wantCode: "body_too_large",
		},
		{
			name: "slowdown", status: 503,
			body:       `<Error><Code>SlowDown</Code><Message>slow down</Message></Error>`,
			wantStatus: 500, wantCode: "io", wantSub: "throttled",
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			calls := int32(0)
			b, _ := newCustomBackend(t, func(w http.ResponseWriter, r *http.Request) {
				atomic.AddInt32(&calls, 1)
				for key, value := range tc.header {
					w.Header().Set(key, value)
				}
				if tc.status == 404 && r.Method == http.MethodHead {
					w.WriteHeader(404)
					return
				}
				w.Header().Set("Content-Type", "application/xml")
				w.WriteHeader(tc.status)
				_, _ = w.Write([]byte(tc.body))
			}, nil)
			_, err := b.Get("object.txt")
			if err == nil || err.Status != tc.wantStatus || err.Code != tc.wantCode {
				t.Fatalf("err = %+v, want status=%d code=%s", err, tc.wantStatus, tc.wantCode)
			}
			if tc.wantSub != "" && !strings.Contains(err.Message, tc.wantSub) {
				t.Fatalf("message %q does not contain %q", err.Message, tc.wantSub)
			}
			for _, forbidden := range tc.forbidSub {
				if strings.Contains(err.Message, forbidden) {
					t.Fatalf("message %q leaks %q", err.Message, forbidden)
				}
			}
			if tc.status == 503 && atomic.LoadInt32(&calls) != 2 {
				t.Fatalf("503 should be retried maxAttempts times, calls=%d", calls)
			}
		})
	}
}

func TestRetryTransientThenSuccess(t *testing.T) {
	var calls int32
	b, _ := newCustomBackend(t, func(w http.ResponseWriter, r *http.Request) {
		n := atomic.AddInt32(&calls, 1)
		w.Header().Set("Retry-After", "0")
		switch n {
		case 1:
			w.WriteHeader(http.StatusInternalServerError)
			_, _ = w.Write([]byte(`<Error><Code>InternalError</Code><Message>try again</Message></Error>`))
		case 2:
			w.WriteHeader(http.StatusTooManyRequests)
			_, _ = w.Write([]byte(`<Error><Code>SlowDown</Code><Message>slow</Message></Error>`))
		default:
			w.WriteHeader(http.StatusOK)
			_, _ = w.Write([]byte("ok-body"))
		}
	}, func(b *Backend) {
		b.maxAttempts = 3
	})
	data, err := b.Get("retry.txt")
	if err != nil || string(data) != "ok-body" {
		t.Fatalf("retried get data=%q err=%+v", data, err)
	}
	if got := atomic.LoadInt32(&calls); got != 3 {
		t.Fatalf("calls = %d, want 3", got)
	}
}

func TestTimeoutAndNetworkErrors(t *testing.T) {
	var calls int32
	b, _ := newCustomBackend(t, func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(&calls, 1)
		<-r.Context().Done()
	}, func(b *Backend) {
		b.timeout = 20 * time.Millisecond
		b.maxAttempts = 2
	})
	start := time.Now()
	_, err := b.Get("slow.txt")
	elapsed := time.Since(start)
	if err == nil || err.Status != 500 || err.Code != "io" || !strings.Contains(err.Message, "timed out") {
		t.Fatalf("timeout err = %+v", err)
	}
	if elapsed > 2*time.Second {
		t.Fatalf("timeout took too long: %s", elapsed)
	}
	if strings.Contains(err.Message, "super-secret-key-value") || strings.Contains(err.Message, "super-secret-token-value") {
		t.Fatalf("timeout error leaks credentials: %q", err.Message)
	}

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
	url := server.URL
	server.Close()
	b2, err2 := New(Config{
		Endpoint: url, Region: "us-east-1", Bucket: "test-bucket", Prefix: "linksave",
		AccessKey: "ak", SecretKey: "secret-value", PathStyle: "on", Timeout: time.Second,
	})
	if err2 != nil {
		t.Fatal(err2)
	}
	b2.retryBase = time.Millisecond
	b2.maxAttempts = 2
	if _, err := b2.Get("x"); err == nil || err.Status != 500 || err.Code != "io" || !strings.Contains(err.Message, "request failed") {
		t.Fatalf("network err = %+v", err)
	}
	if strings.Contains(err.Message, "secret-value") {
		t.Fatalf("network error leaks secret: %q", err.Message)
	}

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if headErr := b.HeadBucket(ctx); headErr == nil || headErr.Status != 500 || headErr.Code != "io" {
		t.Fatalf("canceled HeadBucket err = %+v", headErr)
	}
}

func TestMockAuthFailureMapping(t *testing.T) {
	m := newMockS3(t)
	// Wrong access key.
	wrongKey, err := New(Config{
		Endpoint: m.server.URL, Region: m.region, Bucket: m.bucket, Prefix: "linksave",
		AccessKey: "WRONGACCESSKEY", SecretKey: m.secretKey, PathStyle: "on",
	})
	if err != nil {
		t.Fatal(err)
	}
	wrongKey.retryBase = time.Millisecond
	if _, getErr := wrongKey.Get("x"); getErr == nil || getErr.Status != 403 || getErr.Code != "auth" {
		t.Fatalf("wrong access key err = %+v", getErr)
	} else if strings.Contains(getErr.Message, "WRONGACCESSKEY") || strings.Contains(getErr.Message, m.secretKey) {
		t.Fatalf("wrong access key error leaks credential: %q", getErr.Message)
	}

	// Wrong secret key.
	wrongSecret, err := New(Config{
		Endpoint: m.server.URL, Region: m.region, Bucket: m.bucket, Prefix: "linksave",
		AccessKey: m.accessKey, SecretKey: "wrong-secret-value", PathStyle: "on",
	})
	if err != nil {
		t.Fatal(err)
	}
	wrongSecret.retryBase = time.Millisecond
	if _, getErr := wrongSecret.Get("x"); getErr == nil || getErr.Status != 403 || getErr.Code != "auth" {
		t.Fatalf("wrong secret err = %+v", getErr)
	} else if strings.Contains(getErr.Message, "wrong-secret-value") || strings.Contains(getErr.Message, m.secretKey) ||
		strings.Contains(getErr.Message, "Signature=") {
		t.Fatalf("wrong secret error leaks credential/signature: %q", getErr.Message)
	}

	// Wrong region.
	wrongRegion, err := New(Config{
		Endpoint: m.server.URL, Region: "us-west-2", Bucket: m.bucket, Prefix: "linksave",
		AccessKey: m.accessKey, SecretKey: m.secretKey, PathStyle: "on",
	})
	if err != nil {
		t.Fatal(err)
	}
	wrongRegion.retryBase = time.Millisecond
	_, regionErr := wrongRegion.Get("x")
	if regionErr == nil || regionErr.Status != 500 || regionErr.Code != "io" ||
		!strings.Contains(regionErr.Message, "us-west-2") || !strings.Contains(regionErr.Message, "us-east-1") ||
		!strings.Contains(regionErr.Message, "region mismatch") {
		t.Fatalf("wrong region err = %+v", regionErr)
	}
	if strings.Contains(regionErr.Message, m.secretKey) {
		t.Fatalf("region error leaks secret: %q", regionErr.Message)
	}
}

func TestConcurrentPutAndList(t *testing.T) {
	m := newMockS3(t)
	b := m.backend(t, "linksave")
	var wg sync.WaitGroup
	for i := 0; i < 12; i++ {
		i := i
		wg.Add(1)
		go func() {
			defer wg.Done()
			if _, err := b.Put(fmt.Sprintf("concurrent/%02d.txt", i), []byte(fmt.Sprintf("value-%d", i))); err != nil {
				t.Errorf("put %d: %+v", i, err)
			}
			if _, err := b.List("concurrent"); err != nil {
				t.Errorf("list after put %d: %+v", i, err)
			}
		}()
	}
	wg.Wait()
	entries, err := b.List("concurrent")
	if err != nil || len(entries) != 12 {
		t.Fatalf("concurrent entries = %d err=%+v", len(entries), err)
	}
}
