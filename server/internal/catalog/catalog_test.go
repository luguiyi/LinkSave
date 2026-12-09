package catalog

import (
	"encoding/json"
	"path"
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

func writeObject(t *testing.T, store *storage.Store, rel string, data []byte) {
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

func metaJSON(t *testing.T, kind, core, platform, sha, game string, version uint64, files map[string]int64) []byte {
	t.Helper()
	table := map[string]any{}
	for name, size := range files {
		table[name] = map[string]any{"sha256": strings.Repeat("c", 64), "size": size}
	}
	document := map[string]any{
		"schema":     2,
		"kind":       kind,
		"core":       core,
		"unit":       map[string]any{"platform": platform, "rom_sha256": sha, "game": game},
		"version":    version,
		"device_id":  "rg34xx-test",
		"updated_at": "2026-12-09T10:00:00Z",
		"files":      table,
	}
	data, err := json.Marshal(document)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func fixture(t *testing.T) (*storage.Store, *Catalog) {
	t.Helper()
	store := newStore(t)
	writeObject(t, store, "layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`))

	writeObject(t, store, "GBA/"+shaA+"/state/meta.json",
		metaJSON(t, "state", "mgba", "GBA", shaA, "合金弹头", 3, map[string]int64{"resume.state": 5}))
	writeObject(t, store, "GBA/"+shaA+"/state/resume.state", []byte("hello"))
	writeObject(t, store, "GBA/"+shaA+"/sav/meta.json",
		metaJSON(t, "sav", "", "GBA", shaA, "合金弹头", 2, map[string]int64{"合金弹头.sav": 4}))
	writeObject(t, store, "GBA/"+shaA+"/sav/合金弹头.sav", []byte("sram"))

	// linkslot-style scoped state: <unit>/<core>/meta.json
	writeObject(t, store, "GB/"+shaB+"/state/mgba/meta.json",
		metaJSON(t, "state", "mgba", "GB", shaB, "另一个游戏", 7, map[string]int64{"resume.state": 3}))
	writeObject(t, store, "GB/"+shaB+"/state/mgba/resume.state", []byte("abc"))

	// Unrecognized directories must not break the scan.
	writeObject(t, store, "GBA/not-a-sha/state/meta.json", []byte(`{}`))
	writeObject(t, store, "misc/readme.txt", []byte("x"))
	return store, New(store)
}

func TestGamesScansUnitsAndMetadata(t *testing.T) {
	_, catalog := fixture(t)
	games, layout, warnings, err := catalog.Games()
	if err != nil {
		t.Fatal(err)
	}
	if layout == nil || layout.App != "linksave" || layout.Layout != 2 {
		t.Fatalf("layout = %+v", layout)
	}
	if len(warnings) == 0 {
		t.Fatalf("expected an ignored-directory warning, got none")
	}
	if len(games) != 2 {
		t.Fatalf("games = %d, want 2: %+v", len(games), games)
	}

	var gba *Game
	for i := range games {
		if games[i].RomSHA256 == shaA {
			gba = &games[i]
		}
	}
	if gba == nil {
		t.Fatal("GBA game missing")
	}
	if gba.Platform != "GBA" || gba.Game != "合金弹头" || gba.Dir != "GBA/"+shaA {
		t.Fatalf("game = %+v", gba)
	}
	if gba.Bytes != 9 {
		t.Fatalf("bytes = %d, want 9", gba.Bytes)
	}
	if len(gba.Units) != 2 || gba.Units[0].Kind != "state" || gba.Units[1].Kind != "sav" {
		t.Fatalf("units = %+v", gba.Units)
	}
	state := gba.Units[0]
	if state.Scope != "mgba" || state.Version != 3 || state.Path != "GBA/"+shaA+"/state" {
		t.Fatalf("state = %+v", state)
	}
	if state.UpdatedAt != "2026-12-09T10:00:00Z" {
		t.Fatalf("meta updated_at must win over file mtime: %q", state.UpdatedAt)
	}
	if len(state.Files) != 1 || state.Files[0].Name != "resume.state" || state.Files[0].Size != 5 {
		t.Fatalf("state files = %+v", state.Files)
	}
	if state.Files[0].SHA256 != strings.Repeat("c", 64) {
		t.Fatalf("state file sha = %q", state.Files[0].SHA256)
	}
	if len(state.Meta) == 0 {
		t.Fatal("detail meta payload missing")
	}
}

func TestScopedUnitIsListed(t *testing.T) {
	_, catalog := fixture(t)
	games, _, _, err := catalog.Games()
	if err != nil {
		t.Fatal(err)
	}
	for _, game := range games {
		if game.RomSHA256 != shaB {
			continue
		}
		if len(game.Units) != 1 {
			t.Fatalf("units = %+v", game.Units)
		}
		unit := game.Units[0]
		if unit.Scope != "mgba" || unit.Path != "GB/"+shaB+"/state/mgba" {
			t.Fatalf("unit = %+v", unit)
		}
		return
	}
	t.Fatal("GB game missing")
}

func TestMalformedMetaStillListsFiles(t *testing.T) {
	store := newStore(t)
	writeObject(t, store, "GBA/"+shaA+"/state/meta.json", []byte("{not json"))
	writeObject(t, store, "GBA/"+shaA+"/state/resume.state", []byte("abc"))

	games, _, _, err := New(store).Games()
	if err != nil {
		t.Fatal(err)
	}
	if len(games) != 1 || len(games[0].Units) != 1 {
		t.Fatalf("games = %+v", games)
	}
	unit := games[0].Units[0]
	if unit.Error == "" {
		t.Fatal("malformed meta.json must be reported")
	}
	if len(unit.Files) != 1 || unit.Files[0].Name != "resume.state" {
		t.Fatalf("files = %+v", unit.Files)
	}
}

func TestUTF8BOMIsTolerated(t *testing.T) {
	store := newStore(t)
	bom := []byte{0xEF, 0xBB, 0xBF}
	writeObject(t, store, "layout.json", append(append([]byte{}, bom...),
		[]byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`)...))
	writeObject(t, store, "GBA/"+shaA+"/state/meta.json", append(append([]byte{}, bom...),
		metaJSON(t, "state", "mgba", "GBA", shaA, "合金弹头", 1, map[string]int64{"resume.state": 1})...))
	writeObject(t, store, "GBA/"+shaA+"/state/resume.state", []byte("x"))

	games, layout, _, err := New(store).Games()
	if err != nil {
		t.Fatal(err)
	}
	if layout == nil || len(games) != 1 || games[0].Game != "合金弹头" {
		t.Fatalf("layout=%+v games=%+v", layout, games)
	}
	if games[0].Units[0].Error != "" {
		t.Fatalf("BOM must not be reported as an error: %s", games[0].Units[0].Error)
	}
}

func TestMissingLayoutIsAWarning(t *testing.T) {
	store := newStore(t)
	writeObject(t, store, "GBA/"+shaA+"/state/meta.json", []byte(`{}`))
	_, layout, warnings, err := New(store).Games()
	if err != nil {
		t.Fatal(err)
	}
	if layout != nil {
		t.Fatalf("layout = %+v", layout)
	}
	if !containsWarning(warnings, "layout.json") {
		t.Fatalf("warnings = %v", warnings)
	}
}

func TestSummaryAggregatesPlatformsAndRecent(t *testing.T) {
	_, catalog := fixture(t)
	games, _, warnings, err := catalog.Games()
	if err != nil {
		t.Fatal(err)
	}
	summary := Summarize(games, warnings)
	if summary.Stats.Games != 2 || summary.Stats.Platforms != 2 {
		t.Fatalf("stats = %+v", summary.Stats)
	}
	if summary.Stats.Units != 3 || summary.Stats.Files != 3 || summary.Stats.Bytes != 12 {
		t.Fatalf("stats = %+v", summary.Stats)
	}
	if len(summary.Platforms) != 2 {
		t.Fatalf("platforms = %+v", summary.Platforms)
	}
	if len(summary.Recent) != 3 || summary.Recent[0].UpdatedAt < summary.Recent[len(summary.Recent)-1].UpdatedAt {
		t.Fatalf("recent = %+v", summary.Recent)
	}
}

func TestGameLookupIsCaseInsensitiveForSHA(t *testing.T) {
	_, catalog := fixture(t)
	game, _, _, err := catalog.Game("GBA", strings.ToUpper(shaA))
	if err != nil {
		t.Fatal(err)
	}
	if game == nil || game.Dir != "GBA/"+shaA {
		t.Fatalf("game = %+v", game)
	}
	missing, _, _, err := catalog.Game("GBA", shaB)
	if err != nil {
		t.Fatal(err)
	}
	if missing != nil {
		t.Fatalf("unexpected game: %+v", missing)
	}
}

func TestValidationHelpers(t *testing.T) {
	if !IsSHA(strings.Repeat("a", 64)) || IsSHA(strings.Repeat("g", 64)) || IsSHA("abc") {
		t.Fatal("SHA validation is wrong")
	}
	for _, bad := range []string{"", ".", "..", "a/b", `a\b`, "a\x00b"} {
		if ValidPlatform(bad) {
			t.Fatalf("platform %q should be rejected", bad)
		}
	}
	if !ValidPlatform("GBA") || !ValidPlatform("Nintendo DS") {
		t.Fatal("valid platform rejected")
	}
}

func TestNamespacedRemoteRootIsDiscovered(t *testing.T) {
	store := newStore(t)
	prefix := "linksave"
	writeObject(t, store, prefix+"/layout.json", []byte(`{"layout":2,"app":"linksave","units":["state","sav"]}`))
	writeObject(t, store, prefix+"/GBA/"+shaA+"/state/meta.json",
		metaJSON(t, "state", "mgba", "GBA", shaA, "合金弹头", 1, map[string]int64{"resume.state": 5}))
	writeObject(t, store, prefix+"/GBA/"+shaA+"/state/resume.state", []byte("hello"))

	catalog := New(store)
	if root := catalog.CloudRoot(); root != prefix {
		t.Fatalf("cloud root = %q, want %q", root, prefix)
	}
	games, layout, _, err := catalog.Games()
	if err != nil {
		t.Fatal(err)
	}
	if layout == nil || layout.App != "linksave" {
		t.Fatalf("layout = %+v", layout)
	}
	if len(games) != 1 {
		t.Fatalf("games = %+v", games)
	}
	game := games[0]
	if game.Namespace != prefix || game.Dir != prefix+"/GBA/"+shaA {
		t.Fatalf("game = %+v", game)
	}
	if game.Units[0].Path != prefix+"/GBA/"+shaA+"/state" {
		t.Fatalf("unit path = %q", game.Units[0].Path)
	}
}

func TestRootFilesAreNotPlatforms(t *testing.T) {
	store := newStore(t)
	writeObject(t, store, "layout.json", []byte(`{"layout":2,"app":"linksave","units":[]}`))
	writeObject(t, store, "notes.txt", []byte("hello"))
	games, _, _, err := New(store).Games()
	if err != nil {
		t.Fatal(err)
	}
	if len(games) != 0 {
		t.Fatalf("games = %+v", games)
	}
}

func containsWarning(warnings []string, needle string) bool {
	for _, warning := range warnings {
		if strings.Contains(warning, needle) {
			return true
		}
	}
	return false
}
