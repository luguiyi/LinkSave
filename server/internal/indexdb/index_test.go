package indexdb

import (
	"encoding/json"
	"os"
	"path"
	"path/filepath"
	"strings"
	"testing"

	"github.com/luguiyi/linksave-server/internal/storage"
)

const shaA = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
const shaB = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"

func newStore(t *testing.T) *storage.Store {
	t.Helper()
	store, err := storage.New(t.TempDir(), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	return store
}

func put(t *testing.T, store *storage.Store, rel string, data []byte) {
	t.Helper()
	if parent := path.Dir(rel); parent != "." && parent != "" {
		if _, err := store.Mkdir(parent); err != nil {
			t.Fatalf("mkdir %s: %v", parent, err)
		}
	}
	if _, err := store.Put(rel, data); err != nil {
		t.Fatalf("put %s: %v", rel, err)
	}
}

func meta(t *testing.T, kind, core, platform, sha, game string, version uint64) []byte {
	t.Helper()
	document := map[string]any{
		"schema": 2,
		"kind":   kind,
		"core":   core,
		"unit": map[string]any{
			"platform": platform, "rom_sha256": sha, "game": game,
		},
		"version":    version,
		"device_id":  "rg34xx-test",
		"updated_at": "2026-12-09T10:00:00Z",
		"files": map[string]any{
			"resume.state": map[string]any{"sha256": strings.Repeat("d", 64), "size": 5},
		},
	}
	data, err := json.Marshal(document)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func fixture(t *testing.T) (*storage.Store, string) {
	t.Helper()
	store := newStore(t)
	put(t, store, "linksave/layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`))
	put(t, store, "linksave/GBA/"+shaA+"/state/meta.json",
		meta(t, "state", "mgba", "GBA", shaA, "合金弹头", 7))
	put(t, store, "linksave/GBA/"+shaA+"/state/resume.state", []byte("hello"))
	put(t, store, "linksave/GBA/"+shaA+"/sav/meta.json",
		meta(t, "sav", "", "GBA", shaA, "合金弹头", 6))
	put(t, store, "linksave/GBA/"+shaA+"/sav/合金弹头.sav", []byte("sram"))
	return store, filepath.Join(t.TempDir(), "index.sqlite")
}

func openFixture(t *testing.T, store *storage.Store, path string) *Index {
	t.Helper()
	index, err := Open(path, store, Options{RefreshAfter: -1})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = index.Close() })
	return index
}

func TestIndexBuildsGamesAndDetail(t *testing.T) {
	store, dbPath := fixture(t)
	index := openFixture(t, store, dbPath)

	games, layout, warnings, err := index.Games()
	if err != nil {
		t.Fatal(err)
	}
	if layout == nil || layout.App != "linksave" || len(warnings) != 0 {
		t.Fatalf("layout=%+v warnings=%v", layout, warnings)
	}
	if len(games) != 1 {
		t.Fatalf("games = %+v", games)
	}
	game := games[0]
	if game.Namespace != "linksave" || game.Platform != "GBA" || game.Game != "合金弹头" {
		t.Fatalf("game = %+v", game)
	}
	if len(game.Units) != 2 || game.Units[0].Kind != "state" || game.Units[1].Kind != "sav" {
		t.Fatalf("units = %+v", game.Units)
	}
	if game.Units[0].Version != 7 || game.Units[0].Scope != "mgba" || len(game.Units[0].Files) != 1 {
		t.Fatalf("state unit = %+v", game.Units[0])
	}
	if len(game.Units[0].Meta) == 0 {
		t.Fatal("meta.json payload missing from index")
	}

	namespace, err := index.Namespace()
	if err != nil || namespace != "linksave" {
		t.Fatalf("namespace = %q err=%v", namespace, err)
	}
	detail, _, _, err := index.Game("GBA", strings.ToUpper(shaA))
	if err != nil {
		t.Fatal(err)
	}
	if detail == nil || detail.Game != "合金弹头" {
		t.Fatalf("detail = %+v", detail)
	}
	if _, err := os.Stat(dbPath); err != nil {
		t.Fatalf("index file missing: %v", err)
	}
}

func TestIndexRefreshesAfterMarkDirty(t *testing.T) {
	store, dbPath := fixture(t)
	index := openFixture(t, store, dbPath)

	if games, _, _, err := index.Games(); err != nil || len(games) != 1 {
		t.Fatalf("initial games=%d err=%v", len(games), err)
	}
	put(t, store, "linksave/GB/"+shaB+"/state/meta.json",
		meta(t, "state", "gambatte", "GB", shaB, "Tetris", 2))
	put(t, store, "linksave/GB/"+shaB+"/state/resume.state", []byte("state"))

	// With the time-based refresh disabled, only an explicit dirty mark
	// makes the next query rescan.
	if games, _, _, err := index.Games(); err != nil || len(games) != 1 {
		t.Fatalf("stale games=%d err=%v", len(games), err)
	}
	index.MarkDirty()
	if games, _, _, err := index.Games(); err != nil || len(games) != 2 {
		t.Fatalf("refreshed games=%d err=%v", len(games), err)
	}
}

func TestIndexRebuildsAfterReopen(t *testing.T) {
	store, dbPath := fixture(t)
	index := openFixture(t, store, dbPath)
	if _, _, _, err := index.Games(); err != nil {
		t.Fatal(err)
	}
	if err := index.Close(); err != nil {
		t.Fatal(err)
	}

	reopened, err := Open(dbPath, store, Options{RefreshAfter: -1})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = reopened.Close() })
	games, _, _, err := reopened.Games()
	if err != nil {
		t.Fatal(err)
	}
	if len(games) != 1 || games[0].Game != "合金弹头" {
		t.Fatalf("games = %+v", games)
	}
}

func TestIndexEmptyStore(t *testing.T) {
	store := newStore(t)
	index := openFixture(t, store, filepath.Join(t.TempDir(), "index.sqlite"))
	games, layout, warnings, err := index.Games()
	if err != nil {
		t.Fatal(err)
	}
	if len(games) != 0 || layout != nil {
		t.Fatalf("games=%+v layout=%+v", games, layout)
	}
	if len(warnings) == 0 {
		t.Fatal("empty store should report a layout warning")
	}
}

func TestIndexCloseIsIdempotentAndRejectsQueries(t *testing.T) {
	store, dbPath := fixture(t)
	index, err := Open(dbPath, store, Options{RefreshAfter: -1})
	if err != nil {
		t.Fatal(err)
	}
	if err := index.Close(); err != nil {
		t.Fatal(err)
	}
	if err := index.Close(); err != nil {
		t.Fatal(err)
	}
	if _, _, _, err := index.Games(); err == nil {
		t.Fatal("query after close must fail")
	}
}
