// Package catalog turns LinkSave's cloud layout under the server root into a
// read-only, UI-friendly view.
//
// The on-disk layout is owned by LinkSave:
//
//	layout.json
//	<platform>/<rom-sha256>/<unit>[/<scope>]/meta.json + payload files
//
// This package only reads it. Version arbitration and writes stay in LinkSave.
package catalog

import (
	"bytes"
	"encoding/json"
	"fmt"
	"path"
	"sort"
	"strings"

	"github.com/luguiyi/linksave-server/internal/storage"
)

// File names of the LinkSave cloud layout.
const (
	LayoutName = "layout.json"
	MetaName   = "meta.json"
)

// LayoutInfo mirrors the subset of layout.json the UI displays.
type LayoutInfo struct {
	Layout uint32   `json:"layout"`
	App    string   `json:"app"`
	Units  []string `json:"units"`
}

// File is one payload file inside a unit directory.
type File struct {
	Name     string `json:"name"`
	Size     int64  `json:"size"`
	SHA256   string `json:"sha256,omitempty"`
	Modified string `json:"modified,omitempty"`
}

// MetaFile is the per-file record in meta.json.
type MetaFile struct {
	SHA256 string `json:"sha256"`
	Size   int64  `json:"size"`
}

// Unit is one synchronized unit (state, battery save, or a profile extra).
type Unit struct {
	Kind            string          `json:"unit"`
	Scope           string          `json:"scope,omitempty"`
	Path            string          `json:"path"`
	Version         uint64          `json:"version"`
	PreviousVersion *uint64         `json:"previous_version,omitempty"`
	DeviceID        string          `json:"device_id,omitempty"`
	UpdatedAt       string          `json:"updated_at,omitempty"`
	Bytes           int64           `json:"bytes"`
	Files           []File          `json:"files"`
	Error           string          `json:"error,omitempty"`
	Meta            json.RawMessage `json:"meta,omitempty"`

	game string
}

// Game groups every unit that belongs to one platform + ROM hash.
type Game struct {
	Platform  string `json:"platform"`
	RomSHA256 string `json:"rom_sha256"`
	Game      string `json:"game"`
	Bytes     int64  `json:"bytes"`
	UpdatedAt string `json:"updated_at,omitempty"`
	Units     []Unit `json:"units"`
	// Namespace is the remote_root prefix inside the server root (empty when
	// LinkSave writes layout.json directly at the top level).
	Namespace string `json:"namespace,omitempty"`

	// Dir is the exact on-disk directory (namespace/platform/original-sha).
	// It is kept out of JSON and used by the delete handler so a
	// case-preserving rename still resolves on case-sensitive filesystems.
	Dir string `json:"-"`
}

// Stats is the overview aggregate.
type Stats struct {
	Games     int   `json:"games"`
	Units     int   `json:"units"`
	Files     int   `json:"files"`
	Bytes     int64 `json:"bytes"`
	Platforms int   `json:"platforms"`
}

// PlatformStat is one row of the platform breakdown.
type PlatformStat struct {
	Name  string `json:"name"`
	Games int    `json:"games"`
	Units int    `json:"units"`
	Files int    `json:"files"`
	Bytes int64  `json:"bytes"`
}

// Recent is one entry in the overview's "recently updated" list.
type Recent struct {
	Platform  string `json:"platform"`
	Game      string `json:"game"`
	RomSHA256 string `json:"rom_sha256"`
	Unit      string `json:"unit"`
	Scope     string `json:"scope,omitempty"`
	Version   uint64 `json:"version"`
	DeviceID  string `json:"device_id,omitempty"`
	UpdatedAt string `json:"updated_at,omitempty"`
	Bytes     int64  `json:"bytes"`
}

// Summary is the computed overview payload.
type Summary struct {
	Stats     Stats          `json:"stats"`
	Platforms []PlatformStat `json:"platforms"`
	Recent    []Recent       `json:"recent"`
	Warnings  []string       `json:"warnings"`
}

// Source is the read-only storage surface the catalog needs. It is satisfied
// by the local filesystem store and by remote WebDAV backends.
type Source interface {
	Get(rel string) ([]byte, *storage.Error)
	List(rel string) ([]storage.Entry, *storage.Error)
}

// Catalog reads the cloud layout through a confined storage source.
type Catalog struct {
	store Source
}

// New returns a catalog backed by source.
func New(store Source) *Catalog {
	return &Catalog{store: store}
}

// Games scans the whole cloud and returns every recognized game.
func (c *Catalog) Games() ([]Game, *LayoutInfo, []string, error) {
	games, layout, warnings, err := c.scan()
	return games, layout, warnings, err
}

// Game returns one game by platform and ROM hash.
func (c *Catalog) Game(platform, sha string) (*Game, *LayoutInfo, []string, error) {
	games, layout, warnings, err := c.scan()
	if err != nil {
		return nil, layout, warnings, err
	}
	for i := range games {
		if games[i].Platform == platform && strings.EqualFold(games[i].RomSHA256, sha) {
			return &games[i], layout, warnings, nil
		}
	}
	return nil, layout, warnings, nil
}

// CloudRoot returns the discovered remote_root prefix inside the server root
// (empty when layout.json sits directly at the top level).
func (c *Catalog) CloudRoot() string {
	var warnings []string
	return c.discoverCloudRoot(&warnings)
}

func (c *Catalog) scan() ([]Game, *LayoutInfo, []string, error) {
	warnings := []string{}
	prefix := c.discoverCloudRoot(&warnings)
	layout, layoutWarning := c.readLayout(prefix)
	if layoutWarning != "" {
		warnings = append(warnings, layoutWarning)
	}

	root, err := c.store.List(prefix)
	if err != nil {
		return nil, layout, warnings, fmt.Errorf("read storage root: %s", err.Message)
	}

	byKey := map[string]*Game{}
	ignored := 0
	for _, platformEntry := range root {
		if !platformEntry.IsDir || ignoreName(platformEntry.Name) {
			continue
		}
		platform := platformEntry.Name
		platformDir := path.Join(prefix, platform)
		children, listErr := c.store.List(platformDir)
		if listErr != nil {
			warnings = append(warnings, fmt.Sprintf("无法读取平台目录 %s：%s", platformDir, listErr.Message))
			continue
		}
		for _, shaEntry := range children {
			if !shaEntry.IsDir || ignoreName(shaEntry.Name) {
				continue
			}
			if !IsSHA(shaEntry.Name) {
				ignored++
				continue
			}
			units := c.scanUnits(prefix, platform, shaEntry.Name, &warnings)
			if len(units) == 0 {
				ignored++
				continue
			}
			key := platform + "\x00" + strings.ToLower(shaEntry.Name)
			game := byKey[key]
			if game == nil {
				game = &Game{
					Platform:  platform,
					RomSHA256: strings.ToLower(shaEntry.Name),
					Namespace: prefix,
					Dir:       path.Join(prefix, platform, shaEntry.Name),
				}
				byKey[key] = game
			}
			game.Units = append(game.Units, units...)
		}
	}
	if ignored > 0 {
		warnings = append(warnings, fmt.Sprintf("忽略了 %d 个无法识别的目录（没有 meta.json 或不是 ROM 哈希目录）", ignored))
	}

	games := make([]Game, 0, len(byKey))
	for _, game := range byKey {
		finalizeGame(game)
		games = append(games, *game)
	}
	sort.Slice(games, func(i, j int) bool {
		if games[i].UpdatedAt != games[j].UpdatedAt {
			return games[i].UpdatedAt > games[j].UpdatedAt
		}
		if games[i].Game != games[j].Game {
			return games[i].Game < games[j].Game
		}
		return games[i].RomSHA256 < games[j].RomSHA256
	})
	return games, layout, warnings, nil
}

func (c *Catalog) scanUnits(prefix, platform, sha string, warnings *[]string) []Unit {
	base := path.Join(prefix, platform, sha)
	entries, err := c.store.List(base)
	if err != nil {
		*warnings = append(*warnings, fmt.Sprintf("无法读取 %s：%s", base, err.Message))
		return nil
	}
	var units []Unit
	for _, entry := range entries {
		if !entry.IsDir || ignoreName(entry.Name) {
			continue
		}
		dir := path.Join(base, entry.Name)
		if unit, ok := c.readUnit(entry.Name, "", dir); ok {
			units = append(units, unit)
			continue
		}
		// Scoped units live one level deeper: <unit>/<scope>/meta.json.
		subEntries, listErr := c.store.List(dir)
		if listErr != nil {
			continue
		}
		for _, sub := range subEntries {
			if !sub.IsDir || ignoreName(sub.Name) {
				continue
			}
			subDir := path.Join(dir, sub.Name)
			if unit, ok := c.readUnit(entry.Name, sub.Name, subDir); ok {
				units = append(units, unit)
			}
		}
	}
	return units
}

func (c *Catalog) readUnit(kindHint, scopeHint, dir string) (Unit, bool) {
	metaPath := path.Join(dir, MetaName)
	raw, getErr := c.store.Get(metaPath)
	if getErr != nil {
		return Unit{}, false
	}

	unit := Unit{
		Kind:  kindHint,
		Scope: scopeHint,
		Path:  dir,
		Files: []File{},
	}
	raw = bytes.TrimPrefix(raw, []byte{0xEF, 0xBB, 0xBF})
	var doc metaDocument
	parseErr := json.Unmarshal(raw, &doc)
	if parseErr != nil {
		unit.Error = "meta.json 解析失败：" + parseErr.Error()
	} else {
		unit.Meta = append(json.RawMessage(nil), raw...)
		if doc.Kind != "" {
			unit.Kind = doc.Kind
		}
		if doc.Core != "" {
			unit.Scope = doc.Core
		}
		unit.Version = doc.Version
		unit.PreviousVersion = doc.PreviousVersion
		unit.DeviceID = doc.DeviceID
		unit.UpdatedAt = doc.UpdatedAt
		unit.game = doc.Unit.Game
	}

	entries, err := c.store.List(dir)
	if err != nil {
		unit.Error = "读取单元目录失败：" + err.Message
		return unit, true
	}
	files := make([]File, 0, len(entries))
	// meta.json's updated_at is the device-side logical time; fall back to the
	// newest file mtime only when an old/malformed meta has no timestamp.
	hasMetaTime := unit.UpdatedAt != ""
	for _, entry := range entries {
		if entry.IsDir || entry.Name == MetaName || strings.HasPrefix(entry.Name, ".") {
			continue
		}
		file := File{Name: entry.Name, Size: entry.Size, Modified: entry.Modified}
		if doc.Files != nil {
			if metaFile, ok := doc.Files[entry.Name]; ok {
				file.SHA256 = metaFile.SHA256
			}
		}
		files = append(files, file)
		unit.Bytes += entry.Size
		if !hasMetaTime && entry.Modified > unit.UpdatedAt {
			unit.UpdatedAt = entry.Modified
		}
	}
	sort.Slice(files, func(i, j int) bool { return files[i].Name < files[j].Name })
	unit.Files = files
	return unit, true
}

func (c *Catalog) readLayout(prefix string) (*LayoutInfo, string) {
	raw, err := c.store.Get(path.Join(prefix, LayoutName))
	if err != nil {
		return nil, ""
	}
	raw = bytes.TrimPrefix(raw, []byte{0xEF, 0xBB, 0xBF})
	var info LayoutInfo
	if err := json.Unmarshal(raw, &info); err != nil {
		return nil, "layout.json 无法解析，按目录结构只读展示：" + err.Error()
	}
	if info.Units == nil {
		info.Units = []string{}
	}
	return &info, ""
}

// discoverCloudRoot finds the LinkSave remote_root inside the server root.
//
// LinkSave writes layout.json at the remote root, which may be the server root
// itself or a prefix such as remote_root="/linksave". The server cannot know
// that client-side setting, so it looks for layout.json at the root, one level
// down, then two levels down. When several candidates exist the first one in
// lexical order is used and a warning is reported; a dedicated server root per
// LinkSave cloud is the recommended deployment.
func (c *Catalog) discoverCloudRoot(warnings *[]string) string {
	if c.hasLayout("") {
		return ""
	}

	root, err := c.store.List("")
	if err != nil {
		return ""
	}

	var depthOne []string
	for _, entry := range root {
		if !entry.IsDir || ignoreName(entry.Name) {
			continue
		}
		if c.hasLayout(entry.Name) {
			depthOne = append(depthOne, entry.Name)
		}
	}
	if len(depthOne) > 0 {
		sort.Strings(depthOne)
		if len(depthOne) > 1 {
			*warnings = append(*warnings, "发现多个云端根（layout.json），使用 "+depthOne[0]+"；建议一个服务端 root 只放一个 LinkSave 云端")
		}
		return depthOne[0]
	}

	var depthTwo []string
	for _, entry := range root {
		if !entry.IsDir || ignoreName(entry.Name) {
			continue
		}
		children, listErr := c.store.List(entry.Name)
		if listErr != nil {
			continue
		}
		for _, child := range children {
			if !child.IsDir || ignoreName(child.Name) {
				continue
			}
			candidate := path.Join(entry.Name, child.Name)
			if c.hasLayout(candidate) {
				depthTwo = append(depthTwo, candidate)
			}
		}
	}
	if len(depthTwo) > 0 {
		sort.Strings(depthTwo)
		if len(depthTwo) > 1 {
			*warnings = append(*warnings, "发现多个云端根（layout.json），使用 "+depthTwo[0]+"；建议一个服务端 root 只放一个 LinkSave 云端")
		}
		return depthTwo[0]
	}

	*warnings = append(*warnings, "未找到 layout.json，按服务端根目录只读扫描")
	return ""
}

func (c *Catalog) hasLayout(prefix string) bool {
	_, err := c.store.Get(path.Join(prefix, LayoutName))
	return err == nil
}

func finalizeGame(game *Game) {
	sort.Slice(game.Units, func(i, j int) bool {
		ri, rj := unitRank(game.Units[i].Kind), unitRank(game.Units[j].Kind)
		if ri != rj {
			return ri < rj
		}
		if game.Units[i].Kind != game.Units[j].Kind {
			return game.Units[i].Kind < game.Units[j].Kind
		}
		return game.Units[i].Scope < game.Units[j].Scope
	})
	if game.Game == "" {
		for _, unit := range game.Units {
			if unit.Kind == "state" && unit.game != "" {
				game.Game = unit.game
				break
			}
		}
	}
	if game.Game == "" {
		for _, unit := range game.Units {
			if unit.game != "" {
				game.Game = unit.game
				break
			}
		}
	}
	for _, unit := range game.Units {
		game.Bytes += unit.Bytes
		if unit.UpdatedAt > game.UpdatedAt {
			game.UpdatedAt = unit.UpdatedAt
		}
	}
}

func unitRank(kind string) int {
	switch kind {
	case "state":
		return 0
	case "sav":
		return 1
	default:
		return 2
	}
}

func ignoreName(name string) bool {
	return name == "" || strings.HasPrefix(name, ".")
}

// IsSHA reports whether value is a lowercase or uppercase 64-character hex
// ROM digest.
func IsSHA(value string) bool {
	if len(value) != 64 {
		return false
	}
	for _, r := range value {
		if !strings.ContainsRune("0123456789abcdefABCDEF", r) {
			return false
		}
	}
	return true
}

// ValidPlatform reports whether value is safe to use as one cloud path segment.
func ValidPlatform(value string) bool {
	if value == "" || value == "." || value == ".." {
		return false
	}
	if strings.ContainsAny(value, `/\`) {
		return false
	}
	for _, r := range value {
		if r == 0 || r < 0x20 || r == 0x7f {
			return false
		}
	}
	return true
}

// Summarize computes the overview aggregates from a scanned game list.
func Summarize(games []Game, warnings []string) Summary {
	summary := Summary{
		Platforms: []PlatformStat{},
		Recent:    []Recent{},
		Warnings:  append([]string(nil), warnings...),
	}
	platforms := map[string]*PlatformStat{}
	for _, game := range games {
		summary.Stats.Games++
		summary.Stats.Units += len(game.Units)
		summary.Stats.Bytes += game.Bytes
		for _, unit := range game.Units {
			summary.Stats.Files += len(unit.Files)
		}
		stat := platforms[game.Platform]
		if stat == nil {
			stat = &PlatformStat{Name: game.Platform}
			platforms[game.Platform] = stat
		}
		stat.Games++
		stat.Units += len(game.Units)
		stat.Bytes += game.Bytes
		for _, unit := range game.Units {
			stat.Files += len(unit.Files)
			summary.Recent = append(summary.Recent, Recent{
				Platform:  game.Platform,
				Game:      game.Game,
				RomSHA256: game.RomSHA256,
				Unit:      unit.Kind,
				Scope:     unit.Scope,
				Version:   unit.Version,
				DeviceID:  unit.DeviceID,
				UpdatedAt: unit.UpdatedAt,
				Bytes:     unit.Bytes,
			})
		}
	}
	summary.Stats.Platforms = len(platforms)
	for _, stat := range platforms {
		summary.Platforms = append(summary.Platforms, *stat)
	}
	sort.Slice(summary.Platforms, func(i, j int) bool {
		if summary.Platforms[i].Bytes != summary.Platforms[j].Bytes {
			return summary.Platforms[i].Bytes > summary.Platforms[j].Bytes
		}
		return summary.Platforms[i].Name < summary.Platforms[j].Name
	})
	sort.Slice(summary.Recent, func(i, j int) bool {
		if summary.Recent[i].UpdatedAt != summary.Recent[j].UpdatedAt {
			return summary.Recent[i].UpdatedAt > summary.Recent[j].UpdatedAt
		}
		return summary.Recent[i].Game < summary.Recent[j].Game
	})
	if len(summary.Recent) > 10 {
		summary.Recent = summary.Recent[:10]
	}
	return summary
}

type metaDocument struct {
	Schema          uint32              `json:"schema"`
	Kind            string              `json:"kind"`
	Core            string              `json:"core"`
	Unit            metaUnit            `json:"unit"`
	Version         uint64              `json:"version"`
	PreviousVersion *uint64             `json:"previous_version"`
	DeviceID        string              `json:"device_id"`
	UpdatedAt       string              `json:"updated_at"`
	Files           map[string]MetaFile `json:"files"`
}

type metaUnit struct {
	Platform  string `json:"platform"`
	RomSHA256 string `json:"rom_sha256"`
	Game      string `json:"game"`
}
