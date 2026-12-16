package httpapi

import (
	"archive/tar"
	"encoding/json"
	"io"
	"net/http"
	"path"
	"strconv"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const maxLocalConflictPackBytes = 1 << 30

type localConflictPackFile struct {
	Name        string `json:"name"`
	SHA256      string `json:"sha256"`
	Size        int64  `json:"size"`
	ArchivePath string `json:"archive_path"`
}

type localConflictPackEntry struct {
	ID        string                  `json:"id"`
	Unit      string                  `json:"unit"`
	Name      string                  `json:"name"`
	CreatedAt string                  `json:"created_at"`
	Files     []localConflictPackFile `json:"files"`
}

type localConflictPackManifest struct {
	Schema    int                      `json:"schema"`
	Kind      string                   `json:"kind"`
	CreatedAt string                   `json:"created_at"`
	Platform  string                   `json:"platform"`
	Emulator  string                   `json:"emulator"`
	Game      string                   `json:"game"`
	RomSHA256 string                   `json:"rom_sha256"`
	Entries   []localConflictPackEntry `json:"entries"`
}

type parsedLocalPack struct {
	manifest localConflictPackManifest
	files    map[string]map[string][]byte
}

func validPackEntryID(id string) bool {
	if len(id) < 2 || id[0] != 'e' {
		return false
	}
	_, err := strconv.Atoi(id[1:])
	return err == nil
}

func readLocalConflictPack(w http.ResponseWriter, r *http.Request) (*parsedLocalPack, *storage.Error) {
	r.Body = http.MaxBytesReader(w, r.Body, maxLocalConflictPackBytes)
	tr := tar.NewReader(r.Body)
	var manifestRaw []byte
	archiveFiles := map[string][]byte{}
	for {
		header, nextErr := tr.Next()
		if nextErr == io.EOF {
			break
		}
		if nextErr != nil {
			return nil, &storage.Error{Status: http.StatusBadRequest, Code: "bad_request", Message: "invalid local conflict pack tar: " + nextErr.Error()}
		}
		if header.Typeflag != tar.TypeReg && header.Typeflag != tar.TypeRegA {
			return nil, &storage.Error{Status: http.StatusBadRequest, Code: "bad_request", Message: "local conflict pack may only contain regular files"}
		}
		if header.Size < 0 || header.Size > maxLocalConflictPackBytes {
			return nil, &storage.Error{Status: http.StatusRequestEntityTooLarge, Code: "pack_too_large", Message: "local conflict pack file is too large"}
		}
		name := header.Name
		if name != "manifest.json" && !strings.HasPrefix(name, "files/") {
			return nil, integrityError("local conflict pack contains unexpected path %q", name)
		}
		if name != "manifest.json" && (strings.Contains(name, "..") || strings.Contains(name, "\\") || strings.HasPrefix(name, "/")) {
			return nil, integrityError("local conflict pack contains unsafe path %q", name)
		}
		data, readErr := io.ReadAll(tr)
		if readErr != nil {
			return nil, &storage.Error{Status: http.StatusBadRequest, Code: "bad_request", Message: "failed reading local conflict pack: " + readErr.Error()}
		}
		if name == "manifest.json" {
			if manifestRaw != nil {
				return nil, integrityError("local conflict pack contains duplicate manifest.json")
			}
			manifestRaw = data
		} else {
			if _, dup := archiveFiles[name]; dup {
				return nil, integrityError("local conflict pack contains duplicate path %s", name)
			}
			archiveFiles[name] = data
		}
	}
	if manifestRaw == nil {
		return nil, integrityError("local conflict pack is missing manifest.json")
	}
	var manifest localConflictPackManifest
	if err := json.Unmarshal(manifestRaw, &manifest); err != nil {
		return nil, integrityError("local conflict pack manifest is invalid: %v", err)
	}
	if manifest.Schema != 1 || manifest.Kind != "linksave-local-conflicts-pack" {
		return nil, integrityError("unsupported local conflict pack schema or kind")
	}
	if strings.TrimSpace(manifest.Platform) == "" || strings.TrimSpace(manifest.Game) == "" || !validHexDigest(manifest.RomSHA256) || len(manifest.Entries) == 0 {
		return nil, integrityError("local conflict pack manifest is missing game identity or entries")
	}
	parsed := &parsedLocalPack{manifest: manifest, files: map[string]map[string][]byte{}}
	seenIDs := map[string]bool{}
	referenced := map[string]bool{}
	for _, entry := range manifest.Entries {
		if !validPackEntryID(entry.ID) || seenIDs[entry.ID] {
			return nil, integrityError("local conflict pack has invalid or duplicate entry id %q", entry.ID)
		}
		seenIDs[entry.ID] = true
		if entry.Unit != "sav" && entry.Unit != "state" {
			return nil, integrityError("local conflict pack entry %s has unsupported unit %q", entry.ID, entry.Unit)
		}
		if len(entry.Files) == 0 {
			return nil, integrityError("local conflict pack entry %s has no files", entry.ID)
		}
		entryFiles := map[string][]byte{}
		for _, file := range entry.Files {
			if !validUnitFileName(file.Name) || !validHexDigest(file.SHA256) || file.Size < 0 {
				return nil, integrityError("local conflict pack entry %s has an invalid file record", entry.ID)
			}
			if _, dup := entryFiles[file.Name]; dup {
				return nil, integrityError("local conflict pack entry %s has duplicate file %s", entry.ID, file.Name)
			}
			if !strings.HasPrefix(file.ArchivePath, "files/"+entry.ID+"/f") || strings.Contains(file.ArchivePath, "..") {
				return nil, integrityError("local conflict pack entry %s has invalid archive path", entry.ID)
			}
			if referenced[file.ArchivePath] {
				return nil, integrityError("local conflict pack references archive path %s more than once", file.ArchivePath)
			}
			referenced[file.ArchivePath] = true
			data, ok := archiveFiles[file.ArchivePath]
			if !ok {
				return nil, integrityError("local conflict pack is missing %s", file.ArchivePath)
			}
			if int64(len(data)) != file.Size || !strings.EqualFold(sha256Hex(data), normalizeDigest(file.SHA256)) {
				return nil, integrityError("local conflict pack file %s failed size or SHA-256 verification", file.Name)
			}
			entryFiles[file.Name] = data
		}
		parsed.files[entry.ID] = entryFiles
	}
	if len(referenced) != len(archiveFiles) {
		return nil, integrityError("local conflict pack contains unreferenced payload files")
	}
	return parsed, nil
}

func (s *Server) handleWebLocalConflictInspect(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
		return
	}
	pack, packErr := readLocalConflictPack(w, r)
	if packErr != nil {
		writeStoreError(w, packErr)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "action": "inspected",
		"platform": pack.manifest.Platform, "game": pack.manifest.Game,
		"emulator": pack.manifest.Emulator, "rom_sha256": pack.manifest.RomSHA256,
		"created_at": pack.manifest.CreatedAt, "entries": pack.manifest.Entries,
	})
}

func (s *Server) handleWebLocalConflictRestore(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodPost {
		methodNotAllowed(w, "POST")
		return
	}
	if r.Header.Get(webCSRFHeader) != "1" {
		writeError(w, http.StatusForbidden, "forbidden", "missing "+webCSRFHeader+": 1 header")
		return
	}
	if backend.cfg.ReadOnly {
		writeError(w, http.StatusForbidden, "read_only", "backend is read-only")
		return
	}
	query := r.URL.Query()
	entryID := strings.TrimSpace(query.Get("entry_id"))
	platform := strings.TrimSpace(query.Get("platform"))
	sha := strings.TrimSpace(query.Get("sha"))
	unitKind := strings.TrimSpace(query.Get("unit"))
	scope := strings.TrimSpace(query.Get("scope"))
	expectedRevision := strings.TrimSpace(query.Get("expected_target_revision"))
	if entryID == "" || platform == "" || sha == "" || unitKind == "" || expectedRevision == "" {
		writeError(w, http.StatusBadRequest, "bad_request", "entry_id, platform, sha, unit and expected_target_revision are required")
		return
	}
	pack, packErr := readLocalConflictPack(w, r)
	if packErr != nil {
		writeStoreError(w, packErr)
		return
	}
	var selected *localConflictPackEntry
	for i := range pack.manifest.Entries {
		if pack.manifest.Entries[i].ID == entryID {
			selected = &pack.manifest.Entries[i]
			break
		}
	}
	if selected == nil {
		writeError(w, http.StatusNotFound, "not_found", "entry_id does not exist in this local conflict pack")
		return
	}
	if !strings.EqualFold(pack.manifest.Platform, platform) || !strings.EqualFold(pack.manifest.RomSHA256, sha) {
		writeError(w, http.StatusConflict, "incompatible_pack", "local conflict pack game identity does not match the target")
		return
	}
	if selected.Unit != unitKind {
		writeError(w, http.StatusConflict, "incompatible_unit", "selected local conflict entry unit does not match the target unit")
		return
	}
	backend.writeMu.Lock()
	defer backend.writeMu.Unlock()
	games, _, _, err := s.freshGames(backend)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "io", err.Error())
		return
	}
	game, unit := findHistoryUnit(games, platform, sha, unitKind, scope)
	if game == nil || unit == nil {
		writeError(w, http.StatusNotFound, "not_found", "unit not found; restore requires an existing cloud unit as the target meta template")
		return
	}
	if unitRevision(*unit) != expectedRevision {
		writeError(w, http.StatusConflict, "stale_confirmation", "the target unit changed before restore; refresh history and confirm again")
		return
	}
	currentMetaRaw, getErr := backend.cfg.Backend.Get(path.Join(unit.Path, catalog.MetaName))
	if getErr != nil {
		writeStoreError(w, getErr)
		return
	}
	currentDoc, parseErr := parseUnitMeta(currentMetaRaw)
	if parseErr != nil {
		writeStoreError(w, parseErr)
		return
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(currentMetaRaw, &fields); err != nil {
		writeStoreError(w, integrityError("current meta.json is invalid: %v", err))
		return
	}
	entryFiles := pack.files[entryID]
	newFiles := make(map[string]catalog.MetaFile)
	payload := map[string][]byte{}
	if unitKind == "sav" {
		if len(currentDoc.Files) != 1 || len(entryFiles) != 1 {
			writeError(w, http.StatusConflict, "incompatible_unit", "sav local conflict restore requires one current save file and one conflict save file")
			return
		}
		var savName string
		for name := range currentDoc.Files {
			savName = name
		}
		for _, bytes := range entryFiles {
			newFiles[savName] = catalog.MetaFile{SHA256: sha256Hex(bytes), Size: int64(len(bytes))}
			payload[savName] = bytes
		}
	} else {
		ringCount := 0
		for _, file := range selected.Files {
			bytes := entryFiles[file.Name]
			newFiles[file.Name] = catalog.MetaFile{SHA256: sha256Hex(bytes), Size: int64(len(bytes))}
			payload[file.Name] = bytes
			if strings.HasSuffix(file.Name, ".state") && file.Name != "resume.state" {
				ringCount++
			}
		}
		if rawRing, ok := fields["ring"]; ok {
			var ring map[string]any
			if json.Unmarshal(rawRing, &ring) == nil && ring != nil {
				ring["count"] = ringCount
				fields["ring"] = json.RawMessage(mustJSON(ring))
			}
		}
	}
	nextVersion := unit.Version + 1
	fields["files"] = json.RawMessage(mustJSON(newFiles))
	fields["aggregate_hash"] = json.RawMessage(mustJSON(aggregateManifest(newFiles)))
	fields["version"] = json.RawMessage(mustJSON(nextVersion))
	fields["previous_version"] = json.RawMessage(mustJSON(unit.Version))
	fields["device_id"] = json.RawMessage(mustJSON("web-local-conflict-restore"))
	fields["updated_at"] = json.RawMessage(mustJSON(time.Now().UTC().Format(time.RFC3339)))
	fields["restored_from_local_conflict"] = json.RawMessage(mustJSON(map[string]any{
		"entry_id": entryID, "name": selected.Name, "source": "local_conflict_pack",
	}))
	newMeta, marshalErr := json.Marshal(fields)
	if marshalErr != nil {
		writeError(w, http.StatusInternalServerError, "io", marshalErr.Error())
		return
	}
	hiddenDirs := []string{}
	if children, listErr := backend.cfg.Backend.List(unit.Path); listErr == nil {
		for _, child := range children {
			if child.IsDir && strings.HasPrefix(child.Name, ".") {
				hiddenDirs = append(hiddenDirs, child.Name)
			}
		}
	}
	trashBackup, commitErr := stageAndCommitUnit(backend.cfg.Backend, unit.Path, payload, newMeta, true, "local_conflict_pack_restore")
	if commitErr != nil {
		writeStoreError(w, commitErr)
		return
	}
	if trashBackup != "" {
		for _, name := range hiddenDirs {
			if _, moveErr := backend.cfg.Backend.MoveTree(path.Join(trashBackup, name), path.Join(unit.Path, name), false); moveErr != nil {
				if s.logger != nil {
					s.logger.Printf("web: preserve hidden local history dir %s after restore failed: %s", name, moveErr.Message)
				}
			}
		}
	}
	s.markBackendIndexDirty(backend)
	s.recordAuditEvent(backend, map[string]any{
		"action": "restore_local_conflict_pack_as_new_version", "unit_path": unit.Path,
		"entry_id": entryID, "entry_name": selected.Name, "previous_version": unit.Version,
		"new_version": nextVersion, "actor": "web",
	})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "action": "restored", "entry_id": entryID,
		"unit": unit.Kind, "version": nextVersion, "previous_version": unit.Version, "trashed": trashBackup,
	})
}
