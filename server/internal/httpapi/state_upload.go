package httpapi

import (
	"archive/zip"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"path"
	"sort"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

type ringInfo struct {
	Count int `json:"count"`
	Max   int `json:"max"`
}

type stateMeta struct {
	Schema          uint32              `json:"schema"`
	Kind            string              `json:"kind"`
	Core            json.RawMessage     `json:"core,omitempty"`
	StateFormat     json.RawMessage     `json:"state_format,omitempty"`
	Unit            json.RawMessage     `json:"unit"`
	Version         uint64              `json:"version"`
	PreviousVersion *uint64             `json:"previous_version,omitempty"`
	DeviceID        string              `json:"device_id"`
	UpdatedAt       string              `json:"updated_at"`
	Files           map[string]metaFile `json:"files"`
	AggregateHash   string              `json:"aggregate_hash"`
	Ring            *ringInfo           `json:"ring,omitempty"`
	Slot            json.RawMessage     `json:"slot,omitempty"`
}

func readStateMeta(backend *webBackendState, unitPath string) (stateMeta, *storage.Error) {
	raw, err := backend.cfg.Backend.Get(path.Join(unitPath, metaJSONName))
	if err != nil {
		return stateMeta{}, err
	}
	var meta stateMeta
	if jsonErr := json.Unmarshal(raw, &meta); jsonErr != nil {
		return stateMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "state meta.json is invalid"}
	}
	if meta.Schema != 2 || meta.Kind != "state" {
		return stateMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "unit is not a schema-2 state"}
	}
	if meta.Version == 0 || len(meta.Files) == 0 {
		return stateMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "state meta is incomplete"}
	}
	for name := range meta.Files {
		if !validStateFileName(name) {
			return stateMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "state meta has an invalid file name"}
		}
	}
	return meta, nil
}

func validStateFileName(name string) bool {
	if name == "" || strings.ContainsAny(name, `/\`) || strings.ContainsAny(name, "\x00\r\n") {
		return false
	}
	if name == "resume.state" {
		return true
	}
	if strings.HasSuffix(name, ".state") {
		return validStateStamp(strings.TrimSuffix(name, ".state"))
	}
	if strings.HasSuffix(name, ".png") {
		return validStateStamp(strings.TrimSuffix(name, ".png"))
	}
	return false
}

func validStateStamp(stamp string) bool {
	const layout = "2006-01-02_15-04-05"
	if len(stamp) != len(layout) {
		return false
	}
	parsed, err := time.Parse(layout, stamp)
	return err == nil && parsed.Format(layout) == stamp
}

func stateNeedsRingZip(meta *stateMeta) bool {
	if meta == nil {
		return false
	}
	if meta.Ring != nil && meta.Ring.Count > 0 {
		return true
	}
	for name := range meta.Files {
		if name != "resume.state" {
			return true
		}
	}
	return false
}

func looksLikeZip(body []byte) bool {
	if len(body) < 4 {
		return false
	}
	return bytes.Equal(body[:4], []byte{'P', 'K', 3, 4}) ||
		bytes.Equal(body[:4], []byte{'P', 'K', 5, 6}) ||
		bytes.Equal(body[:4], []byte{'P', 'K', 7, 8})
}

func stateRingNames(files map[string][]byte) (int, error) {
	if _, ok := files["resume.state"]; !ok {
		return 0, errors.New("zip must contain resume.state")
	}
	states := map[string]bool{}
	for name := range files {
		if name == "resume.state" || strings.HasSuffix(name, ".state") {
			stamp := strings.TrimSuffix(name, ".state")
			if name != "resume.state" {
				states[stamp] = true
			}
		}
	}
	count := 0
	for name := range files {
		if name == "resume.state" {
			continue
		}
		switch {
		case strings.HasSuffix(name, ".state"):
			if !validStateStamp(strings.TrimSuffix(name, ".state")) {
				return 0, fmt.Errorf("invalid state file %q", name)
			}
			count++
		case strings.HasSuffix(name, ".png"):
			stamp := strings.TrimSuffix(name, ".png")
			if !validStateStamp(stamp) {
				return 0, fmt.Errorf("invalid thumbnail %q", name)
			}
			if !states[stamp] {
				return 0, fmt.Errorf("thumbnail %q has no matching state", name)
			}
		default:
			return 0, fmt.Errorf("unsupported state file %q", name)
		}
	}
	return count, nil
}

func parseStateZip(body []byte, maxBody int64) (map[string][]byte, int, error) {
	reader, err := zip.NewReader(bytes.NewReader(body), int64(len(body)))
	if err != nil {
		return nil, 0, errors.New("upload is not a valid zip")
	}
	if len(reader.File) > 500 {
		return nil, 0, errors.New("zip contains too many files")
	}
	files := map[string][]byte{}
	var total int64
	for _, entry := range reader.File {
		if entry.FileInfo().IsDir() {
			continue
		}
		name := entry.Name
		if !validStateFileName(name) {
			return nil, 0, fmt.Errorf("unsupported state file %q", name)
		}
		if _, exists := files[name]; exists {
			return nil, 0, fmt.Errorf("duplicate state file %q", name)
		}
		if entry.UncompressedSize64 > uint64(maxBody) {
			return nil, 0, fmt.Errorf("state file %q is too large", name)
		}
		rc, openErr := entry.Open()
		if openErr != nil {
			return nil, 0, fmt.Errorf("open %q: %w", name, openErr)
		}
		data, readErr := io.ReadAll(io.LimitReader(rc, maxBody-total+1))
		rc.Close()
		if readErr != nil {
			return nil, 0, fmt.Errorf("read %q: %w", name, readErr)
		}
		total += int64(len(data))
		if total > maxBody {
			return nil, 0, errors.New("zip uncompressed size is too large")
		}
		files[name] = data
	}
	count, ringErr := stateRingNames(files)
	if ringErr != nil {
		return nil, 0, ringErr
	}
	return files, count, nil
}

func stateFileMap(files map[string][]byte) map[string]metaFile {
	out := make(map[string]metaFile, len(files))
	for name, data := range files {
		out[name] = metaFile{SHA256: sha256Hex(data), Size: int64(len(data))}
	}
	return out
}

func sortedFileNames(files map[string][]byte) []string {
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)
	return names
}

func findStateUnit(game *catalog.Game, scope string) *catalog.Unit {
	for i := range game.Units {
		unit := &game.Units[i]
		if unit.Kind == "state" && unit.Scope == scope {
			return unit
		}
	}
	return nil
}

func unitPathHasChildren(game *catalog.Game, unit *catalog.Unit) bool {
	for i := range game.Units {
		other := &game.Units[i]
		if other.Path != unit.Path && strings.HasPrefix(other.Path, unit.Path+"/") {
			return true
		}
	}
	return false
}

func findTemplateUnit(backend *webBackendState, templatePath string) (*catalog.Game, *catalog.Unit, error) {
	games, _, _, err := backend.catalog.Games()
	if err != nil {
		return nil, nil, err
	}
	for i := range games {
		for j := range games[i].Units {
			unit := &games[i].Units[j]
			if unit.Path == templatePath && unit.Kind == "state" {
				return &games[i], unit, nil
			}
		}
	}
	return nil, nil, errors.New("state template not found")
}

func (s *Server) handleWebStateUpload(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden",
			"missing "+webCSRFHeader+": 1 header")
		return
	}
	backend, ok := s.selectWebBackend(w, r)
	if !ok {
		return
	}
	if backend.cfg.ReadOnly {
		writeError(w, http.StatusForbidden, "read_only", "backend is read-only")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	platform, sha, ok := webGameID(w, r)
	if !ok {
		return
	}
	game, _, _, err := s.loadGame(backend, platform, sha)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	if game == nil {
		writeError(w, http.StatusNotFound, "not_found", "game not found")
		return
	}
	scope := strings.TrimSpace(r.URL.Query().Get("scope"))
	target := findStateUnit(game, scope)
	templatePath := strings.TrimSpace(r.URL.Query().Get("template"))
	var templateMeta *stateMeta
	var targetPath string
	var templateSuffix string
	if target == nil {
		if templatePath == "" {
			writeError(w, http.StatusNotFound, "not_found", "state unit not found; choose a state template to create it")
			return
		}
		templateGame, templateUnit, findErr := findTemplateUnit(backend, templatePath)
		if findErr != nil {
			writeError(w, http.StatusNotFound, "not_found", findErr.Error())
			return
		}
		if templateUnit.Kind != "state" {
			writeError(w, http.StatusBadRequest, "bad_request", "template is not a state unit")
			return
		}
		if templateGame.Platform != game.Platform {
			writeError(w, http.StatusBadRequest, "bad_request", "state template platform does not match the target game")
			return
		}
		meta, metaErr := readStateMeta(backend, templateUnit.Path)
		if metaErr != nil {
			writeStoreError(w, metaErr)
			return
		}
		templateMeta = &meta
		templateSuffix = strings.TrimPrefix(templateUnit.Path, templateGame.Dir+"/")
		targetPath = path.Join(game.Dir, templateSuffix)
	} else {
		if unitPathHasChildren(game, target) {
			writeError(w, http.StatusConflict, "conflict", "state unit contains other units")
			return
		}
		targetPath = target.Path
	}
	if targetPath == "" || !strings.HasPrefix(targetPath, game.Dir+"/") {
		writeError(w, http.StatusInternalServerError, "io", "state target path is outside the game")
		return
	}
	var oldMeta *stateMeta
	if target != nil {
		meta, metaErr := readStateMeta(backend, target.Path)
		if metaErr != nil {
			writeStoreError(w, metaErr)
			return
		}
		oldMeta = &meta
	} else {
		if _, getErr := backend.cfg.Backend.Get(path.Join(targetPath, metaJSONName)); getErr == nil {
			writeError(w, http.StatusConflict, "conflict", "target state unit already exists")
			return
		} else if getErr.Status != 404 {
			writeStoreError(w, getErr)
			return
		}
		if err := s.ensureNewUnitPath(backend, targetPath); err != nil {
			writeStoreError(w, err)
			return
		}
	}

	var sourceIdentity []byte
	for i := range game.Units {
		if len(sourceIdentity) == 0 && len(game.Units[i].Meta) > 0 {
			var doc struct {
				Unit json.RawMessage `json:"unit"`
			}
			if json.Unmarshal(game.Units[i].Meta, &doc) == nil {
				sourceIdentity = doc.Unit
			}
		}
	}
	if len(sourceIdentity) == 0 {
		writeError(w, http.StatusConflict, "conflict", "game has no readable unit identity")
		return
	}
	if oldMeta != nil {
		sourceIdentity = oldMeta.Unit
	}
	identity, identErr := parseUnitIdentity(sourceIdentity)
	if identErr != nil || !strings.EqualFold(identity.Platform, platform) || !strings.EqualFold(identity.RomSHA256, sha) {
		writeError(w, http.StatusConflict, "conflict", "game identity is invalid")
		return
	}

	body, readErr := io.ReadAll(io.LimitReader(r.Body, backend.cfg.Backend.MaxBody()+1))
	if readErr != nil {
		writeError(w, http.StatusBadRequest, "bad_request", "read upload body")
		return
	}
	if int64(len(body)) > backend.cfg.Backend.MaxBody() {
		writeError(w, http.StatusRequestEntityTooLarge, "body_too_large", "upload is too large")
		return
	}

	ringRequired := stateNeedsRingZip(oldMeta)
	if oldMeta == nil {
		ringRequired = stateNeedsRingZip(templateMeta)
	}
	useZip := ringRequired || looksLikeZip(body)
	var files map[string][]byte
	var ringCount int
	var fileName string
	if useZip {
		files, ringCount, err = parseStateZip(body, backend.cfg.Backend.MaxBody())
		if err != nil {
			writeError(w, http.StatusBadRequest, "bad_request", err.Error())
			return
		}
	} else {
		if oldMeta != nil {
			for name := range oldMeta.Files {
				fileName = name
			}
		} else {
			// LinkSave stores the single-file state under the fixed cloud name
			// resume.state, even when the local file is <game>.state.
			fileName = "resume.state"
		}
		if !validStateFileName(fileName) || strings.HasSuffix(fileName, ".png") {
			writeError(w, http.StatusBadRequest, "bad_request", "single-file state target name is invalid")
			return
		}
		files = map[string][]byte{fileName: body}
	}

	base := oldMeta
	if base == nil {
		base = templateMeta
	}
	if base == nil {
		writeError(w, http.StatusConflict, "conflict", "state identity is unavailable")
		return
	}
	nextVersion := uint64(1)
	var previous *uint64
	if oldMeta != nil {
		nextVersion = oldMeta.Version + 1
		value := oldMeta.Version
		previous = &value
	}
	meta := stateMeta{
		Schema:          2,
		Kind:            "state",
		Core:            base.Core,
		StateFormat:     base.StateFormat,
		Unit:            sourceIdentity,
		Version:         nextVersion,
		PreviousVersion: previous,
		DeviceID:        "web-admin",
		UpdatedAt:       time.Now().UTC().Format(time.RFC3339),
		Files:           stateFileMap(files),
		Slot:            base.Slot,
	}
	maxRing := 10
	if base.Ring != nil && base.Ring.Max > 0 {
		maxRing = base.Ring.Max
	}
	if useZip && ringCount > maxRing {
		writeError(w, http.StatusBadRequest, "bad_request",
			fmt.Sprintf("ring has %d states, maximum is %d", ringCount, maxRing))
		return
	}
	// LinkSave requires a ring object on every schema-2 state meta, including
	// single-file states (count 0).
	meta.Ring = &ringInfo{Count: ringCount, Max: maxRing}
	meta.AggregateHash = aggregateHash(meta.Files)
	metaBytes, marshalErr := json.Marshal(meta)
	if marshalErr != nil {
		writeError(w, http.StatusInternalServerError, "io", marshalErr.Error())
		return
	}

	var trashed string
	if target != nil {
		trashPath, trashErr := s.moveToTrash(backend, target.Path)
		if trashErr != nil {
			writeStoreError(w, trashErr)
			return
		}
		trashed = trashPath
	}
	success := false
	defer func() {
		if success || trashed == "" {
			return
		}
		s.restoreTrash(backend, trashed, targetPath)
	}()
	if _, mkErr := backend.cfg.Backend.Mkdir(targetPath); mkErr != nil {
		writeStoreError(w, mkErr)
		return
	}
	for _, name := range sortedFileNames(files) {
		if _, putErr := backend.cfg.Backend.Put(path.Join(targetPath, name), files[name]); putErr != nil {
			writeStoreError(w, putErr)
			return
		}
	}
	if _, putErr := backend.cfg.Backend.Put(path.Join(targetPath, metaJSONName), metaBytes); putErr != nil {
		writeStoreError(w, putErr)
		return
	}
	success = true
	s.markBackendIndexDirty(backend)
	resp := map[string]any{
		"ok":      true,
		"backend": backend.cfg.ID,
		"action":  map[bool]string{true: "replaced", false: "created"}[target != nil],
		"version": nextVersion,
		"ring":    useZip,
		"count":   ringCount,
		"files":   sortedFileNames(files),
		"trashed": trashed,
	}
	writeJSON(w, http.StatusOK, resp)
	if s.logger != nil {
		s.logger.Printf("web: %s state backend=%s game=%s/%s version=%d ring=%t trashed=%s",
			resp["action"], backend.cfg.ID, platform, sha, nextVersion, useZip, trashed)
	}
}
