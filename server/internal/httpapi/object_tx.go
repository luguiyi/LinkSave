package httpapi

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"net/http"
	"path"
	"strings"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const (
	objectPendingRoot = ".linksave-server/pending"
	objectTempRoot    = ".linksave-server/temps"
	objectTempMarker  = ".linksave-tmp."
)

type objectUploadTx struct {
	ID           string
	UnitDir      string
	Token        string
	BaseMetaHash string
	StageDir     string
	Backend      WebBackend
	Files        map[string]struct{}
}

func splitObjectTempName(base string) (logical, token string, ok bool) {
	index := strings.LastIndex(base, objectTempMarker)
	if index <= 0 {
		return "", "", false
	}
	logical = base[:index]
	token = base[index+len(objectTempMarker):]
	if logical == "" || token == "" || strings.ContainsAny(token, "/\\\x00\r\n") {
		return "", "", false
	}
	return logical, token, true
}

func hiddenObjectTempPath(unitDir, base string) string {
	sum := sha256.Sum256([]byte(unitDir + "\x00" + base))
	return path.Join(objectTempRoot, hex.EncodeToString(sum[:])+".bin")
}

// looksLikeSaveUnitDir recognizes LinkSave's layout-2 unit directories, with or
// without a leading library prefix: <prefix>/<platform>/<rom-sha256>/sav and
// <prefix>/<platform>/<rom-sha256>/state[/<scope>]. Temporary object uploads in
// any other directory are ordinary generic object writes and must not be
// hijacked by the save-unit transaction protocol.
func looksLikeSaveUnitDir(dir string) bool {
	parts := strings.Split(strings.Trim(dir, "/"), "/")
	for i, part := range parts {
		if len(part) != 64 || !validHexDigest(part) || i+1 >= len(parts) {
			continue
		}
		switch parts[i+1] {
		case "sav":
			return i+2 == len(parts)
		case "state":
			return i+2 == len(parts) || (i+3 == len(parts) && parts[i+2] != "")
		}
	}
	return false
}

func (s *Server) objectTxKey(stateID, unitDir, token string) string {
	return stateID + "\x00" + unitDir + "\x00" + token
}

func (s *Server) getObjectTx(key string) *objectUploadTx {
	s.objectTxMu.Lock()
	defer s.objectTxMu.Unlock()
	return s.objectTxs[key]
}

// adoptPendingUploadTx keeps older LinkSave CLI builds working. CLI 0.0.8
// used a different temporary token for the payload and meta.json of single-file
// uploads (sav and single-file state), so the meta MOVE has no transaction under
// its own token. If exactly one payload transaction for the same backend, unit
// and base manifest is waiting, re-key it to the meta token and let the normal
// verified commit path consume and clean it up. Multiple candidates are
// ambiguous and are deliberately not merged.
func (s *Server) adoptPendingUploadTx(key, stateID, unitDir, baseHash string) *objectUploadTx {
	s.objectTxMu.Lock()
	defer s.objectTxMu.Unlock()
	if existing := s.objectTxs[key]; existing != nil {
		return existing
	}
	prefix := stateID + "\x00" + unitDir + "\x00"
	var candidateKey string
	var candidate *objectUploadTx
	for otherKey, tx := range s.objectTxs {
		if otherKey == key || !strings.HasPrefix(otherKey, prefix) || tx.UnitDir != unitDir || tx.BaseMetaHash != baseHash {
			continue
		}
		if candidate != nil {
			return nil
		}
		candidateKey = otherKey
		candidate = tx
	}
	if candidate == nil {
		return nil
	}
	delete(s.objectTxs, candidateKey)
	s.objectTxs[key] = candidate
	return candidate
}

func (s *Server) addObjectTxFile(key, name string) {
	s.objectTxMu.Lock()
	defer s.objectTxMu.Unlock()
	if tx := s.objectTxs[key]; tx != nil {
		tx.Files[name] = struct{}{}
	}
}

func (s *Server) dropObjectTx(key string) {
	s.objectTxMu.Lock()
	tx := s.objectTxs[key]
	delete(s.objectTxs, key)
	s.objectTxMu.Unlock()
	if tx != nil && tx.StageDir != "" && tx.Backend != nil {
		_, _ = tx.Backend.RemoveTree(tx.StageDir)
	}
}

func (s *Server) objectTxFiles(key, name string) ([]byte, bool, *storage.Error) {
	s.objectTxMu.Lock()
	tx := s.objectTxs[key]
	if tx == nil {
		s.objectTxMu.Unlock()
		return nil, false, nil
	}
	_, exists := tx.Files[name]
	stageDir := tx.StageDir
	backend := tx.Backend
	s.objectTxMu.Unlock()
	if !exists {
		// This transaction did not upload name (an incremental push skips
		// unchanged files). Report no bytes so the caller reuses oldFiles[name].
		return nil, false, nil
	}
	data, err := backend.Get(path.Join(stageDir, "files", name))
	if err != nil {
		return nil, true, err
	}
	return data, true, nil
}

func activeUnitMetaHash(store *storage.Store, unitDir string) (string, bool, *storage.Error) {
	raw, err := store.Get(path.Join(unitDir, catalog.MetaName))
	if err != nil {
		if err.Status == http.StatusNotFound {
			return "", false, nil
		}
		return "", false, err
	}
	return sha256Hex(raw), true, nil
}

// isProtectedActiveObjectPut reports whether a raw PUT would replace a file
// directly inside a unit that already has a committed manifest. Such writes
// bypass the unit commit protocol and are refused; LinkSave's HTTP client uses
// temporary files plus MOVE, which is intercepted here and committed atomically.
func isProtectedActiveObjectPut(store *storage.Store, rel string) bool {
	if !safeRelativePath(rel) {
		return false
	}
	base := path.Base(rel)
	if _, _, isTemp := splitObjectTempName(base); isTemp {
		return false
	}
	parent := path.Dir(rel)
	if parent == "." || parent == "/" {
		return false
	}
	if !looksLikeSaveUnitDir(parent) {
		return false
	}
	_, err := store.Get(path.Join(parent, catalog.MetaName))
	return err == nil
}

// tryAtomicObjectMove intercepts LinkSave HTTP backend uploads. Data files are
// held in a hidden pending area; only the MOVE of meta.json validates and
// publishes the whole unit. The pending transaction records the base meta hash
// so a second writer that read the same old version gets stale_base instead of
// overwriting the first writer's data or manifest.
func (s *Server) tryAtomicObjectMove(w http.ResponseWriter, state *webBackendState, store *storage.Store, index *indexdb.Index, from, to string) bool {
	if !safeRelativePath(from) || !safeRelativePath(to) {
		return false
	}
	sourceBase := path.Base(from)
	logical, token, isTemp := splitObjectTempName(sourceBase)
	if !isTemp {
		return false
	}
	if path.Dir(from) != path.Dir(to) || logical != path.Base(to) {
		return false
	}
	if logical != catalog.MetaName && !validUnitFileName(logical) {
		return false
	}
	unitDir := path.Dir(to)
	if !looksLikeSaveUnitDir(unitDir) {
		return false
	}
	backend := state.cfg.Backend
	tempPath := hiddenObjectTempPath(unitDir, sourceBase)
	key := s.objectTxKey(state.cfg.ID, unitDir, token)

	if logical != catalog.MetaName {
		baseHash, active, activeErr := activeUnitMetaHash(store, unitDir)
		if activeErr != nil {
			writeStoreError(w, activeErr)
			return true
		}
		_ = active
		if existing := s.getObjectTx(key); existing != nil && existing.BaseMetaHash != baseHash {
			s.dropObjectTx(key)
			_, _ = backend.RemoveTree(tempPath)
			writeError(w, http.StatusConflict, "stale_base", "the target unit changed since this upload began")
			return true
		}
		data, getErr := backend.Get(tempPath)
		if getErr != nil {
			writeStoreError(w, getErr)
			return true
		}
		if int64(len(data)) > backend.MaxBody() {
			writeError(w, http.StatusRequestEntityTooLarge, "body_too_large", "uploaded object exceeds the backend size limit")
			return true
		}
		tx := s.getObjectTx(key)
		if tx == nil {
			id := newTxID()
			tx = &objectUploadTx{
				ID: id, UnitDir: unitDir, Token: token, BaseMetaHash: baseHash,
				StageDir: path.Join(objectPendingRoot, id), Backend: backend, Files: map[string]struct{}{},
			}
			s.objectTxMu.Lock()
			s.objectTxs[key] = tx
			s.objectTxMu.Unlock()
		}
		pendingFile := path.Join(tx.StageDir, "files", logical)
		if _, err := backend.Mkdir(path.Dir(pendingFile)); err != nil {
			s.dropObjectTx(key)
			writeStoreError(w, err)
			return true
		}
		if _, err := backend.Put(pendingFile, data); err != nil {
			s.dropObjectTx(key)
			writeStoreError(w, err)
			return true
		}
		readBack, err := backend.Get(pendingFile)
		if err != nil {
			s.dropObjectTx(key)
			writeStoreError(w, err)
			return true
		}
		if !bytes.Equal(readBack, data) {
			s.dropObjectTx(key)
			writeError(w, http.StatusInternalServerError, "io", "staged upload read-back mismatch")
			return true
		}
		s.addObjectTxFile(key, logical)
		if _, err := backend.RemoveTree(tempPath); err != nil && err.Status != http.StatusNotFound {
			s.dropObjectTx(key)
			writeStoreError(w, err)
			return true
		}
		w.WriteHeader(http.StatusOK)
		return true
	}

	metaRaw, getErr := backend.Get(tempPath)
	if getErr != nil {
		writeStoreError(w, getErr)
		return true
	}
	doc, parseErr := parseUnitMeta(metaRaw)
	if parseErr != nil {
		_, _ = backend.RemoveTree(tempPath)
		s.dropObjectTx(key)
		writeStoreError(w, parseErr)
		return true
	}
	baseHash, active, activeErr := activeUnitMetaHash(store, unitDir)
	if activeErr != nil {
		writeStoreError(w, activeErr)
		return true
	}
	tx := s.getObjectTx(key)
	if tx == nil {
		tx = s.adoptPendingUploadTx(key, state.cfg.ID, unitDir, baseHash)
	}
	baseMismatch := false
	if tx != nil && tx.BaseMetaHash != baseHash {
		baseMismatch = true
	}
	if baseMismatch {
		s.dropObjectTx(key)
		_, _ = backend.RemoveTree(tempPath)
		writeError(w, http.StatusConflict, "stale_base", "the target unit changed since this upload began; retry after refreshing")
		return true
	}
	oldFiles := map[string][]byte{}
	hiddenDirs := []string{}
	if active {
		old, err := readVerifiedUnit(store, unitDir)
		if err != nil {
			_, _ = backend.RemoveTree(tempPath)
			s.dropObjectTx(key)
			writeStoreError(w, err)
			return true
		}
		oldFiles = old.files
		if entries, listErr := backend.List(unitDir); listErr == nil {
			for _, entry := range entries {
				if entry.IsDir && strings.HasPrefix(entry.Name, ".") {
					hiddenDirs = append(hiddenDirs, entry.Name)
				}
			}
		}
	}
	finalFiles := make(map[string][]byte, len(doc.Files))
	for name := range doc.Files {
		data, exists, err := s.objectTxFiles(key, name)
		if err != nil {
			_, _ = backend.RemoveTree(tempPath)
			s.dropObjectTx(key)
			writeStoreError(w, err)
			return true
		}
		if !exists {
			data, exists = oldFiles[name]
		}
		if !exists {
			_, _ = backend.RemoveTree(tempPath)
			s.dropObjectTx(key)
			writeStoreError(w, integrityError("manifest file %s has no uploaded or existing bytes", name))
			return true
		}
		finalFiles[name] = data
	}
	trashBackup, commitErr := stageAndCommitUnit(backend, unitDir, finalFiles, metaRaw, active, "client_sync")
	if commitErr != nil {
		_, _ = backend.RemoveTree(tempPath)
		s.dropObjectTx(key)
		writeStoreError(w, commitErr)
		return true
	}
	// The CLI's force-overwrite backup lives in a hidden sibling directory
	// inside the active unit and is reported to the caller immediately. Preserve
	// those backups in the published unit; the ordinary old files remain in
	// trash under trashBackup.
	if trashBackup != "" {
		for _, name := range hiddenDirs {
			if _, err := backend.MoveTree(path.Join(trashBackup, name), path.Join(unitDir, name), false); err != nil {
				if s.logger != nil {
					s.logger.Printf("web: preserve conflict backup %s failed: %s", name, err.Message)
				}
			}
		}
	}
	_, _ = backend.RemoveTree(tempPath)
	s.dropObjectTx(key)
	s.markStoreIndexDirty(index)
	w.WriteHeader(http.StatusOK)
	return true
}
