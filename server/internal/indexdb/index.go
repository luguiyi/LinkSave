// Package indexdb keeps a rebuildable SQLite index of the LinkSave cloud layout.
//
// The files under the server's storage root stay the source of truth. The index
// is a pure-Go SQLite database (modernc.org/sqlite) used by the web console to
// answer overview/game queries without walking and parsing the whole tree on
// every request. It can be deleted at any time; the next query rebuilds it.
package indexdb

import (
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	_ "modernc.org/sqlite"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const (
	schemaVersion = 2
	defaultTTL    = 30 * time.Second
)

var schemaStatements = []string{
	`CREATE TABLE IF NOT EXISTS state (
		id INTEGER PRIMARY KEY CHECK (id = 1),
		namespace TEXT NOT NULL,
		layout_json TEXT NOT NULL,
		warnings_json TEXT NOT NULL,
		scanned_at TEXT NOT NULL
	)`,
	`CREATE TABLE IF NOT EXISTS games (
		id INTEGER PRIMARY KEY,
		namespace TEXT NOT NULL,
		platform TEXT NOT NULL,
		rom_sha256 TEXT NOT NULL,
		game TEXT NOT NULL,
		bytes INTEGER NOT NULL,
		updated_at TEXT NOT NULL,
		dir TEXT NOT NULL,
		UNIQUE(namespace, platform, rom_sha256)
	)`,
	`CREATE TABLE IF NOT EXISTS units (
		id INTEGER PRIMARY KEY,
		game_id INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
		kind TEXT NOT NULL,
		scope TEXT NOT NULL,
		path TEXT NOT NULL,
		version INTEGER NOT NULL,
		previous_version INTEGER,
		device_id TEXT,
		updated_at TEXT,
		bytes INTEGER NOT NULL,
		error TEXT,
		meta_json TEXT
	)`,
	`CREATE TABLE IF NOT EXISTS files (
		id INTEGER PRIMARY KEY,
		unit_id INTEGER NOT NULL REFERENCES units(id) ON DELETE CASCADE,
		name TEXT NOT NULL,
		size INTEGER NOT NULL,
		sha256 TEXT,
		modified TEXT
	)`,
	`CREATE INDEX IF NOT EXISTS idx_games_updated ON games(updated_at DESC)`,
	`CREATE INDEX IF NOT EXISTS idx_games_platform ON games(platform, game)`,
	`CREATE INDEX IF NOT EXISTS idx_units_game ON units(game_id)`,
	`CREATE INDEX IF NOT EXISTS idx_files_unit ON files(unit_id)`,
}

var dropStatements = []string{
	`DROP TABLE IF EXISTS files`,
	`DROP TABLE IF EXISTS units`,
	`DROP TABLE IF EXISTS games`,
	`DROP TABLE IF EXISTS state`,
}

// Options tunes the index.
type Options struct {
	// RefreshAfter is how long a successful scan is reused before the next
	// query rescans the filesystem. Zero uses the default (30s); a negative
	// value disables the time-based refresh (writes still mark the index
	// dirty).
	RefreshAfter time.Duration
	Logger       *log.Logger
}

// Index is a rebuildable SQLite view of the cloud layout.
type Index struct {
	db        *sql.DB
	path      string
	catalog   *catalog.Catalog
	logger    *log.Logger
	refreshIn time.Duration

	mu              sync.Mutex
	closed          bool
	generation      atomic.Uint64
	builtGeneration uint64
	lastScan        time.Time
}

// Open opens (creating when needed) the index database at path.
func Open(path string, store *storage.Store, options Options) (*Index, error) {
	path = strings.TrimSpace(path)
	if path == "" {
		return nil, errors.New("index path is required")
	}
	if store == nil {
		return nil, errors.New("storage is required")
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return nil, fmt.Errorf("create index directory: %w", err)
	}
	db, err := sql.Open("sqlite", path)
	if err != nil {
		return nil, fmt.Errorf("open sqlite index: %w", err)
	}
	db.SetMaxOpenConns(1)
	db.SetMaxIdleConns(1)
	if err := db.Ping(); err != nil {
		_ = db.Close()
		return nil, fmt.Errorf("open sqlite index: %w", err)
	}
	for _, pragma := range []string{
		"PRAGMA journal_mode=WAL",
		"PRAGMA synchronous=NORMAL",
		"PRAGMA busy_timeout=5000",
		"PRAGMA foreign_keys=ON",
	} {
		if _, err := db.Exec(pragma); err != nil {
			_ = db.Close()
			return nil, fmt.Errorf("configure sqlite index: %w", err)
		}
	}
	if err := prepareSchema(db); err != nil {
		_ = db.Close()
		return nil, fmt.Errorf("prepare sqlite schema: %w", err)
	}
	_ = os.Chmod(path, 0o600)

	ttl := options.RefreshAfter
	if ttl == 0 {
		ttl = defaultTTL
	}
	idx := &Index{
		db:        db,
		path:      path,
		catalog:   catalog.New(store),
		logger:    options.Logger,
		refreshIn: ttl,
	}
	// The first query must not trust data left by a previous process.
	idx.generation.Store(1)
	return idx, nil
}

func prepareSchema(db *sql.DB) error {
	var version int
	if err := db.QueryRow("PRAGMA user_version").Scan(&version); err != nil {
		return err
	}
	if version != schemaVersion {
		for _, statement := range dropStatements {
			if _, err := db.Exec(statement); err != nil {
				return err
			}
		}
	}
	for _, statement := range schemaStatements {
		if _, err := db.Exec(statement); err != nil {
			return err
		}
	}
	_, err := db.Exec(fmt.Sprintf("PRAGMA user_version = %d", schemaVersion))
	return err
}

// Path returns the database file path.
func (i *Index) Path() string { return i.path }

// Close closes the database. Queries after Close fail.
func (i *Index) Close() error {
	i.mu.Lock()
	defer i.mu.Unlock()
	if i.closed {
		return nil
	}
	i.closed = true
	err := i.db.Close()
	if err != nil {
		return fmt.Errorf("close sqlite index: %w", err)
	}
	return nil
}

// MarkDirty tells the next query to rescan the cloud layout.
func (i *Index) MarkDirty() {
	i.generation.Add(1)
}

// EnsureFresh rescans the cloud layout unconditionally.
func (i *Index) EnsureFresh() error {
	i.mu.Lock()
	defer i.mu.Unlock()
	return i.ensureFreshLocked(true)
}

// Namespace returns the discovered remote_root prefix.
func (i *Index) Namespace() (string, error) {
	i.mu.Lock()
	defer i.mu.Unlock()
	if err := i.ensureFreshLocked(false); err != nil {
		return "", err
	}
	namespace, _, _, err := i.loadState()
	return namespace, err
}

// State returns the layout marker and scan warnings.
func (i *Index) State() (string, *catalog.LayoutInfo, []string, error) {
	i.mu.Lock()
	defer i.mu.Unlock()
	if err := i.ensureFreshLocked(false); err != nil {
		return "", nil, nil, err
	}
	return i.loadState()
}

// Games returns every indexed game, newest first.
func (i *Index) Games() ([]catalog.Game, *catalog.LayoutInfo, []string, error) {
	i.mu.Lock()
	defer i.mu.Unlock()
	if err := i.ensureFreshLocked(false); err != nil {
		return nil, nil, nil, err
	}
	_, layout, warnings, err := i.loadState()
	if err != nil {
		return nil, nil, nil, err
	}
	games, err := i.loadGames()
	if err != nil {
		return nil, nil, nil, err
	}
	return games, layout, warnings, nil
}

// Game returns one game by platform and ROM SHA-256.
func (i *Index) Game(platform, sha string) (*catalog.Game, *catalog.LayoutInfo, []string, error) {
	games, layout, warnings, err := i.Games()
	if err != nil {
		return nil, layout, warnings, err
	}
	for index := range games {
		if games[index].Platform == platform && strings.EqualFold(games[index].RomSHA256, sha) {
			return &games[index], layout, warnings, nil
		}
	}
	return nil, layout, warnings, nil
}

func (i *Index) ensureFreshLocked(force bool) error {
	if i.closed {
		return errors.New("index is closed")
	}
	generation := i.generation.Load()
	freshByTime := i.refreshIn < 0 ||
		(i.refreshIn > 0 && !i.lastScan.IsZero() && time.Since(i.lastScan) < i.refreshIn)
	if !force && generation == i.builtGeneration && freshByTime {
		return nil
	}
	games, layout, warnings, err := i.catalog.Games()
	if err != nil {
		return fmt.Errorf("scan cloud layout: %w", err)
	}
	namespace := ""
	if len(games) > 0 {
		namespace = games[0].Namespace
	} else {
		namespace = i.catalog.CloudRoot()
	}
	if err := i.replaceLocked(games, namespace, layout, warnings); err != nil {
		return err
	}
	i.builtGeneration = generation
	i.lastScan = time.Now()
	if i.logger != nil {
		i.logger.Printf("sqlite index refreshed: games=%d units=%d", len(games), countUnits(games))
	}
	return nil
}

func countUnits(games []catalog.Game) int {
	total := 0
	for _, game := range games {
		total += len(game.Units)
	}
	return total
}

func (i *Index) replaceLocked(games []catalog.Game, namespace string, layout *catalog.LayoutInfo, warnings []string) error {
	layoutJSON := "null"
	if layout != nil {
		encoded, err := json.Marshal(layout)
		if err != nil {
			return fmt.Errorf("encode layout: %w", err)
		}
		layoutJSON = string(encoded)
	}
	warnings = append([]string(nil), warnings...)
	warningsJSON, err := json.Marshal(warnings)
	if err != nil {
		return fmt.Errorf("encode warnings: %w", err)
	}

	tx, err := i.db.Begin()
	if err != nil {
		return fmt.Errorf("begin index transaction: %w", err)
	}
	defer func() { _ = tx.Rollback() }()

	for _, statement := range []string{
		"DELETE FROM files",
		"DELETE FROM units",
		"DELETE FROM games",
		"DELETE FROM state",
	} {
		if _, err := tx.Exec(statement); err != nil {
			return fmt.Errorf("clear index: %w", err)
		}
	}
	if _, err := tx.Exec(
		`INSERT INTO state(id, namespace, layout_json, warnings_json, scanned_at)
		 VALUES(1, ?, ?, ?, ?)`,
		namespace, layoutJSON, string(warningsJSON), time.Now().UTC().Format(time.RFC3339Nano),
	); err != nil {
		return fmt.Errorf("write index state: %w", err)
	}

	for _, game := range games {
		result, err := tx.Exec(
			`INSERT INTO games(namespace, platform, rom_sha256, game, bytes, updated_at, dir)
			 VALUES(?, ?, ?, ?, ?, ?, ?)`,
			game.Namespace, game.Platform, game.RomSHA256, game.Game, game.Bytes, game.UpdatedAt, game.Dir,
		)
		if err != nil {
			return fmt.Errorf("index game %s/%s: %w", game.Platform, game.RomSHA256, err)
		}
		gameID, err := result.LastInsertId()
		if err != nil {
			return fmt.Errorf("index game id: %w", err)
		}
		for _, unit := range game.Units {
			var previous any
			if unit.PreviousVersion != nil {
				previous = int64(*unit.PreviousVersion)
			}
			var meta any
			if len(unit.Meta) > 0 {
				meta = string(unit.Meta)
			}
			var device any
			if unit.DeviceID != "" {
				device = unit.DeviceID
			}
			var updated any
			if unit.UpdatedAt != "" {
				updated = unit.UpdatedAt
			}
			var unitError any
			if unit.Error != "" {
				unitError = unit.Error
			}
			result, err := tx.Exec(
				`INSERT INTO units(game_id, kind, scope, path, version, previous_version,
				                   device_id, updated_at, bytes, error, meta_json)
				 VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
				gameID, unit.Kind, unit.Scope, unit.Path, int64(unit.Version), previous,
				device, updated, unit.Bytes, unitError, meta,
			)
			if err != nil {
				return fmt.Errorf("index unit %s: %w", unit.Path, err)
			}
			unitID, err := result.LastInsertId()
			if err != nil {
				return fmt.Errorf("index unit id: %w", err)
			}
			for _, file := range unit.Files {
				var sha any
				if file.SHA256 != "" {
					sha = file.SHA256
				}
				var modified any
				if file.Modified != "" {
					modified = file.Modified
				}
				if _, err := tx.Exec(
					`INSERT INTO files(unit_id, name, size, sha256, modified)
					 VALUES(?, ?, ?, ?, ?)`,
					unitID, file.Name, file.Size, sha, modified,
				); err != nil {
					return fmt.Errorf("index file %s: %w", file.Name, err)
				}
			}
		}
	}
	if err := tx.Commit(); err != nil {
		return fmt.Errorf("commit index: %w", err)
	}
	return nil
}

func (i *Index) loadState() (string, *catalog.LayoutInfo, []string, error) {
	var namespace, layoutJSON, warningsJSON string
	err := i.db.QueryRow(
		`SELECT namespace, layout_json, warnings_json FROM state WHERE id = 1`,
	).Scan(&namespace, &layoutJSON, &warningsJSON)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil, nil, nil
	}
	if err != nil {
		return "", nil, nil, fmt.Errorf("read index state: %w", err)
	}
	var layout *catalog.LayoutInfo
	if layoutJSON != "" && layoutJSON != "null" {
		if err := json.Unmarshal([]byte(layoutJSON), &layout); err != nil {
			return "", nil, nil, fmt.Errorf("decode indexed layout: %w", err)
		}
	}
	warnings := []string{}
	if warningsJSON != "" && warningsJSON != "null" {
		if err := json.Unmarshal([]byte(warningsJSON), &warnings); err != nil {
			return "", nil, nil, fmt.Errorf("decode indexed warnings: %w", err)
		}
	}
	return namespace, layout, warnings, nil
}

func (i *Index) loadGames() ([]catalog.Game, error) {
	rows, err := i.db.Query(
		`SELECT id, namespace, platform, rom_sha256, game, bytes, updated_at, dir
		 FROM games
		 ORDER BY updated_at DESC, game, rom_sha256`,
	)
	if err != nil {
		return nil, fmt.Errorf("query games: %w", err)
	}
	defer rows.Close()

	type gameRef struct {
		index int
	}
	gameIndex := map[int64]gameRef{}
	games := []catalog.Game{}
	for rows.Next() {
		var id int64
		var game catalog.Game
		if err := rows.Scan(
			&id, &game.Namespace, &game.Platform, &game.RomSHA256, &game.Game,
			&game.Bytes, &game.UpdatedAt, &game.Dir,
		); err != nil {
			return nil, fmt.Errorf("scan game: %w", err)
		}
		game.Units = []catalog.Unit{}
		gameIndex[id] = gameRef{index: len(games)}
		games = append(games, game)
	}
	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("iterate games: %w", err)
	}

	type unitRef struct {
		game int
		unit int
	}
	unitIndex := map[int64]unitRef{}
	unitRows, err := i.db.Query(
		`SELECT id, game_id, kind, scope, path, version, previous_version, device_id,
		        updated_at, bytes, error, meta_json
		 FROM units
		 ORDER BY game_id,
		          CASE kind WHEN 'state' THEN 0 WHEN 'sav' THEN 1 ELSE 2 END,
		          kind, scope, path`,
	)
	if err != nil {
		return nil, fmt.Errorf("query units: %w", err)
	}
	defer unitRows.Close()
	for unitRows.Next() {
		var id, gameID, version, bytes int64
		var kind, scope, path string
		var previous sql.NullInt64
		var device, updated, unitError, meta sql.NullString
		if err := unitRows.Scan(
			&id, &gameID, &kind, &scope, &path, &version, &previous, &device,
			&updated, &bytes, &unitError, &meta,
		); err != nil {
			return nil, fmt.Errorf("scan unit: %w", err)
		}
		ref, ok := gameIndex[gameID]
		if !ok {
			continue
		}
		unit := catalog.Unit{
			Kind:      kind,
			Scope:     scope,
			Path:      path,
			Version:   uint64(version),
			Bytes:     bytes,
			DeviceID:  device.String,
			UpdatedAt: updated.String,
			Error:     unitError.String,
			Files:     []catalog.File{},
		}
		if previous.Valid {
			value := uint64(previous.Int64)
			unit.PreviousVersion = &value
		}
		if meta.Valid && meta.String != "" {
			unit.Meta = json.RawMessage(meta.String)
		}
		refGame := &games[ref.index]
		refGame.Units = append(refGame.Units, unit)
		unitIndex[id] = unitRef{game: ref.index, unit: len(refGame.Units) - 1}
	}
	if err := unitRows.Err(); err != nil {
		return nil, fmt.Errorf("iterate units: %w", err)
	}

	fileRows, err := i.db.Query(
		`SELECT unit_id, name, size, sha256, modified FROM files ORDER BY unit_id, name`,
	)
	if err != nil {
		return nil, fmt.Errorf("query files: %w", err)
	}
	defer fileRows.Close()
	for fileRows.Next() {
		var unitID int64
		var file catalog.File
		var sha, modified sql.NullString
		if err := fileRows.Scan(&unitID, &file.Name, &file.Size, &sha, &modified); err != nil {
			return nil, fmt.Errorf("scan file: %w", err)
		}
		ref, ok := unitIndex[unitID]
		if !ok {
			continue
		}
		file.SHA256 = sha.String
		file.Modified = modified.String
		unit := &games[ref.game].Units[ref.unit]
		unit.Files = append(unit.Files, file)
	}
	if err := fileRows.Err(); err != nil {
		return nil, fmt.Errorf("iterate files: %w", err)
	}
	return games, nil
}
