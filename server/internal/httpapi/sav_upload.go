package httpapi

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"path"
	"sort"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const metaJSONName = "meta.json"

type metaFile struct {
	SHA256 string `json:"sha256"`
	Size   int64  `json:"size"`
}

type savMeta struct {
	Schema          uint32              `json:"schema"`
	Kind            string              `json:"kind"`
	Unit            json.RawMessage     `json:"unit"`
	Version         uint64              `json:"version"`
	PreviousVersion *uint64             `json:"previous_version,omitempty"`
	DeviceID        string              `json:"device_id"`
	UpdatedAt       string              `json:"updated_at"`
	Files           map[string]metaFile `json:"files"`
	AggregateHash   string              `json:"aggregate_hash"`
	Slot            json.RawMessage     `json:"slot,omitempty"`
}

type unitIdentity struct {
	Platform  string `json:"platform"`
	RomSHA256 string `json:"rom_sha256"`
	Game      string `json:"game"`
}

func parseUnitIdentity(raw []byte) (unitIdentity, error) {
	var identity unitIdentity
	if len(raw) == 0 {
		return identity, errors.New("missing unit identity")
	}
	if err := json.Unmarshal(raw, &identity); err != nil {
		return identity, err
	}
	if identity.Platform == "" || identity.RomSHA256 == "" || identity.Game == "" {
		return identity, errors.New("incomplete unit identity")
	}
	return identity, nil
}

func validMetaFileName(name string) bool {
	if name == "" || name == "." || name == ".." || strings.ContainsAny(name, `/\`) {
		return false
	}
	if strings.ContainsAny(name, "\x00\r\n") {
		return false
	}
	return strings.HasSuffix(strings.ToLower(name), ".sav")
}

func aggregateHash(files map[string]metaFile) string {
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)
	hasher := sha256.New()
	for _, name := range names {
		hasher.Write([]byte(name))
		hasher.Write([]byte{0})
		hasher.Write([]byte(files[name].SHA256))
		hasher.Write([]byte{'\n'})
	}
	return "sha256:" + hex.EncodeToString(hasher.Sum(nil))
}

func readSavMeta(backend *webBackendState, unitPath string) (savMeta, *storage.Error) {
	raw, err := backend.cfg.Backend.Get(path.Join(unitPath, metaJSONName))
	if err != nil {
		return savMeta{}, err
	}
	var meta savMeta
	if jsonErr := json.Unmarshal(raw, &meta); jsonErr != nil {
		return savMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "sav meta.json is invalid"}
	}
	if meta.Schema != 2 || meta.Kind != "sav" {
		return savMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "unit is not a schema-2 sav"}
	}
	if len(meta.Files) != 1 {
		return savMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "sav meta must list exactly one file"}
	}
	for name := range meta.Files {
		if !validMetaFileName(name) {
			return savMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "sav meta has an invalid file name"}
		}
	}
	if meta.Version == 0 {
		return savMeta{}, &storage.Error{Status: 409, Code: "conflict", Message: "sav meta has no version"}
	}
	return meta, nil
}

func (s *Server) restoreTrash(backend *webBackendState, trashed, target string) {
	if trashed == "" {
		return
	}
	_, _ = backend.cfg.Backend.RemoveTree(target)
	if _, err := backend.cfg.Backend.Mkdir(path.Dir(target)); err != nil {
		if s.logger != nil {
			s.logger.Printf("web: restore %s failed (mkdir): %s", target, err.Message)
		}
		return
	}
	if _, err := backend.cfg.Backend.MoveTree(trashed, target, false); err != nil {
		if s.logger != nil {
			s.logger.Printf("web: restore %s failed (move): %s", target, err.Message)
		}
	}
}

func (s *Server) handleWebSavUpload(w http.ResponseWriter, r *http.Request) {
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

	var target *catalog.Unit
	var sourceIdentity []byte
	var sourceSlot []byte
	for i := range game.Units {
		unit := &game.Units[i]
		if unit.Kind == "sav" && unit.Scope == "" && target == nil {
			target = unit
		}
		if len(sourceIdentity) == 0 && len(unit.Meta) > 0 {
			var doc struct {
				Unit json.RawMessage `json:"unit"`
				Slot json.RawMessage `json:"slot"`
			}
			if json.Unmarshal(unit.Meta, &doc) == nil {
				sourceIdentity = doc.Unit
				sourceSlot = doc.Slot
			}
		}
	}
	if len(sourceIdentity) == 0 {
		writeError(w, http.StatusConflict, "conflict", "game has no readable LinkSave meta")
		return
	}
	identity, identErr := parseUnitIdentity(sourceIdentity)
	if identErr != nil {
		writeError(w, http.StatusConflict, "conflict", "game unit identity is invalid")
		return
	}
	if !strings.EqualFold(identity.Platform, platform) || !strings.EqualFold(identity.RomSHA256, sha) {
		writeError(w, http.StatusConflict, "conflict", "game identity does not match the request")
		return
	}
	fileName := identity.Game + ".sav"
	if target != nil {
		oldMeta, metaErr := readSavMeta(backend, target.Path)
		if metaErr != nil {
			writeStoreError(w, metaErr)
			return
		}
		for name := range oldMeta.Files {
			fileName = name
		}
		oldIdentity, oldErr := parseUnitIdentity(oldMeta.Unit)
		if oldErr != nil || !strings.EqualFold(oldIdentity.Platform, platform) ||
			!strings.EqualFold(oldIdentity.RomSHA256, sha) {
			writeError(w, http.StatusConflict, "conflict", "existing sav identity is invalid")
			return
		}
		sourceIdentity = oldMeta.Unit
		sourceSlot = oldMeta.Slot
	}
	if !validMetaFileName(fileName) {
		writeError(w, http.StatusBadRequest, "bad_request", "battery save file name is invalid")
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

	unitPath := path.Join(game.Dir, "sav")
	if target != nil {
		unitPath = target.Path
	} else {
		if err := s.ensureNewUnitPath(backend, unitPath); err != nil {
			writeStoreError(w, err)
			return
		}
	}
	var oldMeta *savMeta
	if target != nil {
		meta, metaErr := readSavMeta(backend, target.Path)
		if metaErr != nil {
			writeStoreError(w, metaErr)
			return
		}
		oldMeta = &meta
	}
	file := metaFile{SHA256: sha256Hex(body), Size: int64(len(body))}
	nextVersion := uint64(1)
	var previous *uint64
	if oldMeta != nil {
		nextVersion = oldMeta.Version + 1
		value := oldMeta.Version
		previous = &value
	}
	meta := savMeta{
		Schema:          2,
		Kind:            "sav",
		Unit:            sourceIdentity,
		Version:         nextVersion,
		PreviousVersion: previous,
		DeviceID:        "web-admin",
		UpdatedAt:       time.Now().UTC().Format(time.RFC3339),
		Files:           map[string]metaFile{fileName: file},
		AggregateHash:   aggregateHash(map[string]metaFile{fileName: file}),
		Slot:            sourceSlot,
	}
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
		s.restoreTrash(backend, trashed, unitPath)
	}()
	if _, mkErr := backend.cfg.Backend.Mkdir(unitPath); mkErr != nil {
		writeStoreError(w, mkErr)
		return
	}
	if _, putErr := backend.cfg.Backend.Put(path.Join(unitPath, fileName), body); putErr != nil {
		writeStoreError(w, putErr)
		return
	}
	if _, putErr := backend.cfg.Backend.Put(path.Join(unitPath, metaJSONName), metaBytes); putErr != nil {
		writeStoreError(w, putErr)
		return
	}
	success = true
	s.markBackendIndexDirty(backend)
	if s.logger != nil {
		action := "created"
		if target != nil {
			action = "replaced"
		}
		s.logger.Printf("web: %s sav backend=%s game=%s/%s version=%d bytes=%d trashed=%s remote=%s",
			action, backend.cfg.ID, platform, sha, nextVersion, len(body), trashed, r.RemoteAddr)
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"backend": backend.cfg.ID,
		"action":  map[bool]string{true: "replaced", false: "created"}[target != nil],
		"version": nextVersion,
		"file":    fileName,
		"sha256":  file.SHA256,
		"size":    file.Size,
		"trashed": trashed,
	})
}

func sha256Hex(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}
