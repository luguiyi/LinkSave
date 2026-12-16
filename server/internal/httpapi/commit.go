package httpapi

import (
	"bytes"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/http"
	"path"
	"sort"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/catalog"
	"github.com/luguiyi/linksave-server/internal/storage"
)

const (
	txRoot          = ".linksave-server/transactions"
	txStagePrefix   = ".linksave-tx-"
	txPhasePrepared = "prepared"
	txPhaseOldMoved = "old_moved"
	historyRoot     = ".linksave-server/history"
)

type unitMetaDocument struct {
	Schema        uint32                      `json:"schema"`
	Kind          string                      `json:"kind"`
	Core          json.RawMessage             `json:"core,omitempty"`
	StateFormat   json.RawMessage             `json:"state_format,omitempty"`
	Unit          unitIdentity                `json:"unit"`
	Version       uint64                      `json:"version"`
	DeviceID      string                      `json:"device_id"`
	UpdatedAt     string                      `json:"updated_at"`
	Files         map[string]catalog.MetaFile `json:"files"`
	AggregateHash string                      `json:"aggregate_hash,omitempty"`
}

type verifiedUnit struct {
	dir     string
	metaRaw []byte
	doc     unitMetaDocument
	files   map[string][]byte
	total   int64
}

type txRecord struct {
	ID          string `json:"id"`
	Phase       string `json:"phase"`
	Target      string `json:"target"`
	Stage       string `json:"stage"`
	Backup      string `json:"backup,omitempty"`
	TrashBase   string `json:"trash_base,omitempty"`
	HadOld      bool   `json:"had_old"`
	OldMetaHash string `json:"old_meta_hash,omitempty"`
	CreatedAt   string `json:"created_at"`
}

type snapshotRecord struct {
	ID            string          `json:"id"`
	UnitPath      string          `json:"unit_path"`
	Kind          string          `json:"kind"`
	Version       uint64          `json:"version"`
	DeviceID      string          `json:"device_id,omitempty"`
	UpdatedAt     string          `json:"updated_at,omitempty"`
	CreatedAt     string          `json:"created_at"`
	Reason        string          `json:"reason,omitempty"`
	MetaSHA256    string          `json:"meta_sha256"`
	AggregateHash string          `json:"aggregate_hash,omitempty"`
	FileCount     int             `json:"file_count"`
	TotalBytes    int64           `json:"total_bytes"`
	Verified      bool            `json:"verified"`
	Pinned        bool            `json:"pinned,omitempty"`
	Core          json.RawMessage `json:"core,omitempty"`
	StateFormat   json.RawMessage `json:"state_format,omitempty"`
}

func integrityError(format string, args ...any) *storage.Error {
	return &storage.Error{
		Status:  http.StatusUnprocessableEntity,
		Code:    "integrity_mismatch",
		Message: fmt.Sprintf(format, args...),
	}
}

func normalizeDigest(value string) string {
	return strings.TrimPrefix(strings.TrimSpace(value), "sha256:")
}

func validHexDigest(value string) bool {
	value = normalizeDigest(value)
	if len(value) != 64 {
		return false
	}
	_, err := hex.DecodeString(value)
	return err == nil
}

func validUnitFileName(name string) bool {
	if name == "" || name == "." || name == ".." || name == catalog.MetaName {
		return false
	}
	if strings.HasPrefix(name, ".") || strings.ContainsAny(name, `/\`) {
		return false
	}
	return !strings.ContainsAny(name, "\x00\r\n")
}

func aggregateManifest(files map[string]catalog.MetaFile) string {
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)
	hasher := sha256.New()
	for _, name := range names {
		hasher.Write([]byte(name))
		hasher.Write([]byte{0})
		hasher.Write([]byte(normalizeDigest(files[name].SHA256)))
		hasher.Write([]byte{'\n'})
	}
	return "sha256:" + hex.EncodeToString(hasher.Sum(nil))
}

func parseUnitMeta(raw []byte) (unitMetaDocument, *storage.Error) {
	var doc unitMetaDocument
	clean := bytes.TrimPrefix(raw, []byte{0xEF, 0xBB, 0xBF})
	if err := json.Unmarshal(clean, &doc); err != nil {
		return doc, integrityError("meta.json is invalid: %v", err)
	}
	if len(doc.Files) == 0 {
		return doc, integrityError("meta.json does not list any payload files")
	}
	for name, file := range doc.Files {
		if !validUnitFileName(name) {
			return doc, integrityError("meta.json contains an invalid file name %q", name)
		}
		if file.Size < 0 {
			return doc, integrityError("meta.json records a negative size for %s", name)
		}
		if !validHexDigest(file.SHA256) {
			return doc, integrityError("meta.json records an invalid SHA-256 for %s", name)
		}
	}
	if strings.TrimSpace(doc.AggregateHash) != "" {
		want := aggregateManifest(doc.Files)
		if !strings.EqualFold(normalizeDigest(doc.AggregateHash), normalizeDigest(want)) {
			return doc, integrityError("meta.json aggregate hash does not match its file table")
		}
	}
	return doc, nil
}

func validateUnitBytes(metaRaw []byte, files map[string][]byte) (unitMetaDocument, *storage.Error) {
	doc, err := parseUnitMeta(metaRaw)
	if err != nil {
		return doc, err
	}
	if len(files) != len(doc.Files) {
		return doc, integrityError("manifest lists %d file(s) but payload has %d", len(doc.Files), len(files))
	}
	for name, entry := range doc.Files {
		data, ok := files[name]
		if !ok {
			return doc, integrityError("manifest file %s is missing from payload", name)
		}
		if int64(len(data)) != entry.Size {
			return doc, integrityError("%s size mismatch: manifest %d, actual %d", name, entry.Size, len(data))
		}
		if !strings.EqualFold(sha256Hex(data), normalizeDigest(entry.SHA256)) {
			return doc, integrityError("%s SHA-256 mismatch: manifest %s, actual %s", name, normalizeDigest(entry.SHA256), sha256Hex(data))
		}
	}
	return doc, nil
}

// readVerifiedUnit reads a unit directory and verifies that the manifest and
// the actual payload bytes agree exactly. The returned payload is the data
// that was hashed, so callers never copy unverified bytes.
func readVerifiedUnit(backend catalog.Source, dir string) (*verifiedUnit, *storage.Error) {
	metaRaw, err := backend.Get(path.Join(dir, catalog.MetaName))
	if err != nil {
		return nil, err
	}
	doc, err := parseUnitMeta(metaRaw)
	if err != nil {
		return nil, err
	}
	entries, err := backend.List(dir)
	if err != nil {
		return nil, err
	}
	actual := make(map[string]storage.Entry)
	for _, entry := range entries {
		if entry.Name == catalog.MetaName || strings.HasPrefix(entry.Name, ".") {
			continue
		}
		if entry.IsDir {
			return nil, integrityError("unit directory %s contains an unexpected subdirectory %s", dir, entry.Name)
		}
		if !validUnitFileName(entry.Name) {
			return nil, integrityError("unit directory %s contains an invalid file name %q", dir, entry.Name)
		}
		actual[entry.Name] = entry
	}
	if len(actual) != len(doc.Files) {
		return nil, integrityError("unit directory %s has %d payload file(s) but meta.json lists %d", dir, len(actual), len(doc.Files))
	}
	names := make([]string, 0, len(doc.Files))
	for name := range doc.Files {
		names = append(names, name)
	}
	sort.Strings(names)
	verified := &verifiedUnit{
		dir:     dir,
		metaRaw: append([]byte(nil), metaRaw...),
		doc:     doc,
		files:   make(map[string][]byte, len(doc.Files)),
	}
	for _, name := range names {
		entry, ok := actual[name]
		if !ok {
			return nil, integrityError("manifest file %s is missing from %s", name, dir)
		}
		manifest := doc.Files[name]
		if entry.Size != manifest.Size {
			return nil, integrityError("%s size mismatch: manifest %d, stored %d", name, manifest.Size, entry.Size)
		}
		data, getErr := backend.Get(path.Join(dir, name))
		if getErr != nil {
			return nil, getErr
		}
		if int64(len(data)) != manifest.Size {
			return nil, integrityError("%s size mismatch: manifest %d, actual %d", name, manifest.Size, len(data))
		}
		actualSHA := sha256Hex(data)
		if !strings.EqualFold(actualSHA, normalizeDigest(manifest.SHA256)) {
			return nil, integrityError("%s SHA-256 mismatch: manifest %s, actual %s", name, normalizeDigest(manifest.SHA256), actualSHA)
		}
		verified.files[name] = data
		verified.total += int64(len(data))
	}
	return verified, nil
}

func unitRevision(unit catalog.Unit) string {
	sum := sha256.Sum256(unit.Meta)
	return fmt.Sprintf("v%d:sha256:%s", unit.Version, hex.EncodeToString(sum[:]))
}

func newTxID() string {
	random := make([]byte, 6)
	if _, err := rand.Read(random); err != nil {
		for i := range random {
			random[i] = byte(time.Now().UnixNano() >> (i * 8))
		}
	}
	return time.Now().UTC().Format("20060102T150405.000000000Z") + "-" + hex.EncodeToString(random)
}

func safeRelativePath(value string) bool {
	if value == "" || strings.HasPrefix(value, "/") || strings.HasSuffix(value, "/") ||
		strings.Contains(value, "\\") || strings.ContainsAny(value, "\x00\r\n") {
		return false
	}
	for _, part := range strings.Split(value, "/") {
		if part == "" || part == "." || part == ".." {
			return false
		}
	}
	return true
}

func validateTxRecord(rec txRecord) error {
	if !safeRelativePath(rec.Target) || !safeRelativePath(rec.Stage) {
		return fmt.Errorf("transaction %s has an unsafe path", rec.ID)
	}
	if path.Dir(rec.Target) != path.Dir(rec.Stage) ||
		!strings.HasPrefix(path.Base(rec.Stage), txStagePrefix) ||
		!strings.HasSuffix(rec.Stage, ".new") {
		return fmt.Errorf("transaction %s has an invalid staging path", rec.ID)
	}
	if rec.Phase != txPhasePrepared && rec.Phase != txPhaseOldMoved {
		return fmt.Errorf("transaction %s has unknown phase %q", rec.ID, rec.Phase)
	}
	if !rec.HadOld && (rec.Backup != "" || rec.TrashBase != "") {
		return fmt.Errorf("transaction %s has backup paths for a create", rec.ID)
	}
	if rec.Backup != "" {
		if !safeRelativePath(rec.Backup) || !strings.HasPrefix(rec.Backup, trashRoot+"/") ||
			!strings.HasSuffix(rec.Backup, "/"+rec.Target) ||
			!safeRelativePath(rec.TrashBase) || !strings.HasPrefix(rec.TrashBase, trashRoot+"/") {
			return fmt.Errorf("transaction %s has an invalid trash backup path", rec.ID)
		}
	}
	if rec.Phase == txPhaseOldMoved && rec.Backup == "" {
		return fmt.Errorf("transaction %s moved the old unit without a backup", rec.ID)
	}
	return nil
}

func txJournalPath(id string) string {
	return path.Join(txRoot, id+".json")
}

func writeTxRecord(backend WebBackend, rec txRecord) *storage.Error {
	data, err := json.Marshal(rec)
	if err != nil {
		return &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: err.Error()}
	}
	if _, mkErr := backend.Mkdir(txRoot); mkErr != nil {
		return mkErr
	}
	if _, putErr := backend.Put(txJournalPath(rec.ID), data); putErr != nil {
		return putErr
	}
	readBack, getErr := backend.Get(txJournalPath(rec.ID))
	if getErr != nil {
		return getErr
	}
	if !bytes.Equal(readBack, data) {
		return &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: "transaction journal read-back mismatch"}
	}
	return nil
}

func removeTxRecord(backend WebBackend, id string) *storage.Error {
	if _, err := backend.RemoveTree(txJournalPath(id)); err != nil {
		return err
	}
	return nil
}

func backendDirExists(backend catalog.Source, rel string) (bool, *storage.Error) {
	_, err := backend.List(rel)
	if err == nil {
		return true, nil
	}
	if err.Status == http.StatusNotFound {
		return false, nil
	}
	return false, err
}

func removeBackendTreeIfPresent(backend WebBackend, rel string) *storage.Error {
	if rel == "" {
		return nil
	}
	if _, err := backend.RemoveTree(rel); err != nil && err.Status != http.StatusNotFound {
		return err
	}
	return nil
}

func targetMetaHash(backend catalog.Source, dir string) (string, *storage.Error) {
	raw, err := backend.Get(path.Join(dir, catalog.MetaName))
	if err != nil {
		return "", err
	}
	return sha256Hex(raw), nil
}

func targetIsIntactOld(backend catalog.Source, rec txRecord) bool {
	if rec.OldMetaHash == "" {
		return false
	}
	verified, err := readVerifiedUnit(backend, rec.Target)
	if err != nil {
		return false
	}
	return sha256Hex(verified.metaRaw) == rec.OldMetaHash
}

func restoreBackupToTarget(backend WebBackend, rec txRecord) error {
	if rec.Backup == "" {
		return fmt.Errorf("transaction %s has no backup to restore", rec.ID)
	}
	if err := removeBackendTreeIfPresent(backend, rec.Target); err != nil {
		return fmt.Errorf("remove incomplete target: %s", err.Message)
	}
	if _, err := backend.Mkdir(path.Dir(rec.Target)); err != nil {
		return fmt.Errorf("recreate target parent: %s", err.Message)
	}
	moved, err := backend.MoveTree(rec.Backup, rec.Target, false)
	if err != nil {
		return fmt.Errorf("restore backup: %s", err.Message)
	}
	if !moved {
		if _, metaErr := backend.Get(path.Join(rec.Target, catalog.MetaName)); metaErr != nil {
			return fmt.Errorf("restore backup: backup is missing")
		}
	}
	if _, metaErr := backend.Get(path.Join(rec.Target, catalog.MetaName)); metaErr != nil {
		return fmt.Errorf("restore backup: target meta missing after move: %s", metaErr.Message)
	}
	if rec.TrashBase != "" {
		if cleanupErr := removeBackendTreeIfPresent(backend, rec.TrashBase); cleanupErr != nil {
			return fmt.Errorf("cleanup restored trash entry: %s", cleanupErr.Message)
		}
	}
	return nil
}

// recoverTransaction drives one unfinished unit commit to a complete state.
// It is safe to call after a synchronous failure and after a process restart.
func recoverTransaction(backend WebBackend, rec txRecord) error {
	if err := validateTxRecord(rec); err != nil {
		return err
	}
	switch rec.Phase {
	case txPhasePrepared:
		if !rec.HadOld {
			stageExists, err := backendDirExists(backend, rec.Stage)
			if err != nil {
				return fmt.Errorf("check staging directory: %s", err.Message)
			}
			if stageExists {
				if err := removeBackendTreeIfPresent(backend, rec.Target); err != nil {
					return fmt.Errorf("remove incomplete new target: %s", err.Message)
				}
				if err := removeBackendTreeIfPresent(backend, rec.Stage); err != nil {
					return fmt.Errorf("remove staging directory: %s", err.Message)
				}
			} else {
				targetExists, err := backendDirExists(backend, rec.Target)
				if err != nil {
					return fmt.Errorf("check create target: %s", err.Message)
				}
				if targetExists {
					if _, verifyErr := readVerifiedUnit(backend, rec.Target); verifyErr != nil {
						if removeErr := removeBackendTreeIfPresent(backend, rec.Target); removeErr != nil {
							return fmt.Errorf("remove incomplete new target: %s", removeErr.Message)
						}
					}
				}
			}
			if err := removeTxRecord(backend, rec.ID); err != nil {
				return fmt.Errorf("remove transaction journal: %s", err.Message)
			}
			return nil
		}
		// A replacement journal is persisted before the old unit moves. If the
		// original is still active, the move never took effect; drop the stage.
		if targetIsIntactOld(backend, rec) {
			if rec.TrashBase != "" {
				if err := removeBackendTreeIfPresent(backend, rec.TrashBase); err != nil {
					return fmt.Errorf("cleanup unused trash backup: %s", err.Message)
				}
			}
			if err := removeBackendTreeIfPresent(backend, rec.Stage); err != nil {
				return fmt.Errorf("remove staging directory: %s", err.Message)
			}
			if err := removeTxRecord(backend, rec.ID); err != nil {
				return fmt.Errorf("remove transaction journal: %s", err.Message)
			}
			return nil
		}
		if rec.Backup == "" {
			return fmt.Errorf("transaction %s lost both target and backup", rec.ID)
		}
		backupExists, err := backendDirExists(backend, rec.Backup)
		if err != nil {
			return fmt.Errorf("check backup: %s", err.Message)
		}
		if !backupExists {
			return fmt.Errorf("transaction %s cannot restore missing backup", rec.ID)
		}
		if err := restoreBackupToTarget(backend, rec); err != nil {
			return err
		}
		if err := removeBackendTreeIfPresent(backend, rec.Stage); err != nil {
			return fmt.Errorf("remove staging directory: %s", err.Message)
		}
		if err := removeTxRecord(backend, rec.ID); err != nil {
			return fmt.Errorf("remove transaction journal: %s", err.Message)
		}
		return nil

	case txPhaseOldMoved:
		if targetIsIntactOld(backend, rec) {
			if err := removeBackendTreeIfPresent(backend, rec.Stage); err != nil {
				return fmt.Errorf("remove staging directory: %s", err.Message)
			}
			if rec.TrashBase != "" {
				if err := removeBackendTreeIfPresent(backend, rec.TrashBase); err != nil {
					return fmt.Errorf("cleanup duplicate trash backup: %s", err.Message)
				}
			}
			if err := removeTxRecord(backend, rec.ID); err != nil {
				return fmt.Errorf("remove transaction journal: %s", err.Message)
			}
			return nil
		}
		backupExists, err := backendDirExists(backend, rec.Backup)
		if err != nil {
			return fmt.Errorf("check backup: %s", err.Message)
		}
		if !backupExists {
			return fmt.Errorf("transaction %s cannot restore missing backup", rec.ID)
		}
		if err := restoreBackupToTarget(backend, rec); err != nil {
			return err
		}
		if err := removeBackendTreeIfPresent(backend, rec.Stage); err != nil {
			return fmt.Errorf("remove staging directory: %s", err.Message)
		}
		if err := removeTxRecord(backend, rec.ID); err != nil {
			return fmt.Errorf("remove transaction journal: %s", err.Message)
		}
		return nil
	}
	return fmt.Errorf("transaction %s has unsupported phase %q", rec.ID, rec.Phase)
}

func (s *Server) recoverBackendTransactions(backend *webBackendState) error {
	entries, err := backend.cfg.Backend.List(txRoot)
	if err != nil {
		if err.Status == http.StatusNotFound {
			// There may still be orphaned implicit upload staging; clean it below.
			entries = nil
		} else {
			return fmt.Errorf("list transaction journal: %s", err.Message)
		}
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].Name < entries[j].Name })
	for _, entry := range entries {
		if entry.IsDir || !strings.HasSuffix(entry.Name, ".json") {
			continue
		}
		rel := path.Join(txRoot, entry.Name)
		raw, getErr := backend.cfg.Backend.Get(rel)
		if getErr != nil {
			return fmt.Errorf("read transaction journal %s: %s", entry.Name, getErr.Message)
		}
		var rec txRecord
		if jsonErr := json.Unmarshal(raw, &rec); jsonErr != nil {
			return fmt.Errorf("parse transaction journal %s: %w", entry.Name, jsonErr)
		}
		if rec.ID == "" {
			rec.ID = strings.TrimSuffix(entry.Name, ".json")
		}
		if recoveryErr := recoverTransaction(backend.cfg.Backend, rec); recoveryErr != nil {
			return fmt.Errorf("recover transaction %s: %w", rec.ID, recoveryErr)
		}
		if s.logger != nil {
			s.logger.Printf("web: recovered interrupted transaction id=%s backend=%s target=%s", rec.ID, backend.cfg.ID, rec.Target)
		}
	}
	// Implicit object-upload sessions are process-local and were never
	// published as active units. A restart cannot resume them, so discard their
	// hidden staging and temporary PUT objects.
	for _, root := range []string{objectPendingRoot, objectTempRoot} {
		if _, cleanupErr := backend.cfg.Backend.RemoveTree(root); cleanupErr != nil && cleanupErr.Status != http.StatusNotFound {
			return fmt.Errorf("cleanup orphaned upload staging: %s", cleanupErr.Message)
		}
	}
	return nil
}

func (s *Server) ensureBackendRecovered(backend *webBackendState) error {
	if backend == nil {
		return nil
	}
	backend.recoverMu.Lock()
	defer backend.recoverMu.Unlock()
	if backend.recovered {
		return nil
	}
	if err := s.recoverBackendTransactions(backend); err != nil {
		return err
	}
	backend.recovered = true
	return nil
}

func scopeFromUnitPath(unitPath string) string {
	parts := strings.Split(unitPath, "/")
	if len(parts) >= 2 && parts[len(parts)-2] == "state" {
		return parts[len(parts)-1]
	}
	return ""
}

func historyUnitKey(unitPath string) string {
	sum := sha256.Sum256([]byte(unitPath))
	return hex.EncodeToString(sum[:16])
}

func historyUnitRoot(unitPath string) string {
	return path.Join(historyRoot, historyUnitKey(unitPath))
}

func snapshotRootPath(unitPath, id string) string {
	return path.Join(historyUnitRoot(unitPath), id)
}

func snapshotUnitDir(unitPath, id string) string {
	return path.Join(snapshotRootPath(unitPath, id), "unit")
}

func snapshotRecordPath(unitPath, id string) string {
	return path.Join(snapshotRootPath(unitPath, id), "snapshot.json")
}

func validSnapshotID(id string) bool {
	return id != "" && id != "." && id != ".." && !strings.Contains(id, "..") &&
		!strings.ContainsAny(id, "/\\\x00\r\n")
}

func writeUnitSnapshot(backend WebBackend, old *verifiedUnit, destDir, reason string) (*snapshotRecord, *storage.Error) {
	id := newTxID()
	root := snapshotRootPath(destDir, id)
	unitDir := snapshotUnitDir(destDir, id)
	if _, err := backend.Mkdir(unitDir); err != nil {
		return nil, err
	}
	cleanup := func() { _, _ = backend.RemoveTree(root) }
	names := make([]string, 0, len(old.files))
	for name := range old.files {
		names = append(names, name)
	}
	sort.Strings(names)
	for _, name := range names {
		if _, err := backend.Put(path.Join(unitDir, name), old.files[name]); err != nil {
			cleanup()
			return nil, err
		}
	}
	if _, err := backend.Put(path.Join(unitDir, catalog.MetaName), old.metaRaw); err != nil {
		cleanup()
		return nil, err
	}
	stored, err := readVerifiedUnit(backend, unitDir)
	if err != nil {
		cleanup()
		return nil, err
	}
	if !bytes.Equal(stored.metaRaw, old.metaRaw) {
		cleanup()
		return nil, integrityError("history snapshot meta.json differs from the source snapshot")
	}
	for name, data := range old.files {
		if !bytes.Equal(stored.files[name], data) {
			cleanup()
			return nil, integrityError("history snapshot payload %s differs from the source bytes", name)
		}
	}
	rec := &snapshotRecord{
		ID:            id,
		UnitPath:      destDir,
		Kind:          old.doc.Kind,
		Version:       old.doc.Version,
		DeviceID:      old.doc.DeviceID,
		UpdatedAt:     old.doc.UpdatedAt,
		CreatedAt:     time.Now().UTC().Format(time.RFC3339Nano),
		Reason:        reason,
		MetaSHA256:    sha256Hex(old.metaRaw),
		AggregateHash: old.doc.AggregateHash,
		FileCount:     len(old.files),
		TotalBytes:    old.total,
		Verified:      true,
		Core:          append(json.RawMessage(nil), old.doc.Core...),
		StateFormat:   append(json.RawMessage(nil), old.doc.StateFormat...),
	}
	raw, marshalErr := json.Marshal(rec)
	if marshalErr != nil {
		cleanup()
		return nil, &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: marshalErr.Error()}
	}
	if _, err := backend.Put(snapshotRecordPath(destDir, id), raw); err != nil {
		cleanup()
		return nil, err
	}
	readBack, getErr := backend.Get(snapshotRecordPath(destDir, id))
	if getErr != nil {
		cleanup()
		return nil, getErr
	}
	if !bytes.Equal(readBack, raw) {
		cleanup()
		return nil, &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: "history snapshot record read-back mismatch"}
	}
	return rec, nil
}

func listUnitSnapshots(backend catalog.Source, unitPath string) ([]snapshotRecord, *storage.Error) {
	entries, err := backend.List(historyUnitRoot(unitPath))
	if err != nil {
		if err.Status == http.StatusNotFound {
			return []snapshotRecord{}, nil
		}
		return nil, err
	}
	records := make([]snapshotRecord, 0, len(entries))
	for _, entry := range entries {
		if !entry.IsDir || !validSnapshotID(entry.Name) {
			continue
		}
		raw, getErr := backend.Get(snapshotRecordPath(unitPath, entry.Name))
		if getErr != nil {
			return nil, getErr
		}
		var rec snapshotRecord
		if jsonErr := json.Unmarshal(raw, &rec); jsonErr != nil {
			return nil, integrityError("history snapshot record %s is invalid: %v", entry.Name, jsonErr)
		}
		if rec.ID == "" {
			rec.ID = entry.Name
		}
		if rec.UnitPath != unitPath || !validSnapshotID(rec.ID) {
			return nil, integrityError("history snapshot record %s has an invalid identity", entry.Name)
		}
		records = append(records, rec)
	}
	sort.Slice(records, func(i, j int) bool {
		if records[i].CreatedAt != records[j].CreatedAt {
			return records[i].CreatedAt > records[j].CreatedAt
		}
		return records[i].ID > records[j].ID
	})
	return records, nil
}

func loadUnitSnapshot(backend catalog.Source, unitPath, id string) (*snapshotRecord, *verifiedUnit, *storage.Error) {
	if !validSnapshotID(id) {
		return nil, nil, &storage.Error{Status: http.StatusBadRequest, Code: "bad_request", Message: "invalid snapshot id"}
	}
	raw, err := backend.Get(snapshotRecordPath(unitPath, id))
	if err != nil {
		return nil, nil, err
	}
	var rec snapshotRecord
	if jsonErr := json.Unmarshal(raw, &rec); jsonErr != nil {
		return nil, nil, integrityError("history snapshot record %s is invalid: %v", id, jsonErr)
	}
	if rec.ID != id || rec.UnitPath != unitPath {
		return nil, nil, integrityError("history snapshot record %s does not belong to this unit", id)
	}
	verified, verifyErr := readVerifiedUnit(backend, snapshotUnitDir(unitPath, id))
	if verifyErr != nil {
		return nil, nil, verifyErr
	}
	if rec.MetaSHA256 != "" && sha256Hex(verified.metaRaw) != rec.MetaSHA256 {
		return nil, nil, integrityError("history snapshot %s meta hash does not match its record", id)
	}
	return &rec, verified, nil
}

// stageAndCommitUnit writes a complete new unit into an isolated sibling
// directory, verifies the staged copy, journals the switch, and only then
// makes it the active unit. On any synchronous failure it restores the old
// unit (or leaves the target absent for a create). Callers must hold the
// backend write lock and have resolved concurrent writers.
func stageAndCommitUnit(backend WebBackend, destDir string, files map[string][]byte, metaRaw []byte, hadOld bool, reason string) (string, *storage.Error) {
	if !safeRelativePath(destDir) {
		return "", &storage.Error{Status: http.StatusBadRequest, Code: "bad_request", Message: "invalid unit path"}
	}
	if _, err := validateUnitBytes(metaRaw, files); err != nil {
		return "", err
	}
	for name, data := range files {
		if int64(len(data)) > backend.MaxBody() {
			return "", &storage.Error{Status: http.StatusRequestEntityTooLarge, Code: "body_too_large", Message: fmt.Sprintf("%s exceeds the backend object size limit", name)}
		}
	}

	oldMetaHash := ""
	var oldVerified *verifiedUnit
	if hadOld {
		old, err := readVerifiedUnit(backend, destDir)
		if err != nil {
			return "", err
		}
		oldVerified = old
		oldMetaHash = sha256Hex(old.metaRaw)
	} else {
		exists, err := backendDirExists(backend, destDir)
		if err != nil {
			return "", err
		}
		if exists {
			entries, listErr := backend.List(destDir)
			if listErr != nil {
				return "", listErr
			}
			if len(entries) > 0 {
				return "", &storage.Error{Status: http.StatusConflict, Code: "conflict", Message: "target unit already exists"}
			}
			// The HTTP client creates the unit directory before staging files.
			// Remove the verified-empty placeholder so the staged directory can
			// be published with a non-overwriting MoveTree.
			if _, removeErr := backend.RemoveTree(destDir); removeErr != nil {
				return "", removeErr
			}
		}
	}

	id := newTxID()
	stageDir := path.Join(path.Dir(destDir), txStagePrefix+id+".new")
	rec := txRecord{
		ID:          id,
		Phase:       txPhasePrepared,
		Target:      destDir,
		Stage:       stageDir,
		HadOld:      hadOld,
		OldMetaHash: oldMetaHash,
		CreatedAt:   time.Now().UTC().Format(time.RFC3339Nano),
	}
	if hadOld {
		rec.TrashBase = newTrashBase()
		rec.Backup = path.Join(rec.TrashBase, destDir)
	}
	if err := validateTxRecord(rec); err != nil {
		return "", &storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: err.Error()}
	}

	if _, err := backend.Mkdir(stageDir); err != nil {
		return "", err
	}
	stageOK := false
	defer func() {
		if !stageOK {
			_, _ = backend.RemoveTree(stageDir)
		}
	}()
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)
	for _, name := range names {
		if _, err := backend.Put(path.Join(stageDir, name), files[name]); err != nil {
			return "", err
		}
	}
	if _, err := backend.Put(path.Join(stageDir, catalog.MetaName), metaRaw); err != nil {
		return "", err
	}
	staged, err := readVerifiedUnit(backend, stageDir)
	if err != nil {
		return "", err
	}
	if !bytes.Equal(staged.metaRaw, metaRaw) {
		return "", integrityError("staged meta.json differs from the committed manifest")
	}
	for name, data := range files {
		if !bytes.Equal(staged.files[name], data) {
			return "", integrityError("staged payload %s differs from source bytes", name)
		}
	}
	if err := writeTxRecord(backend, rec); err != nil {
		return "", err
	}
	stageOK = true

	createdSnapshotRoot := ""
	abort := func(primary *storage.Error) (string, *storage.Error) {
		if createdSnapshotRoot != "" {
			_, _ = backend.RemoveTree(createdSnapshotRoot)
		}
		if recoveryErr := recoverTransaction(backend, rec); recoveryErr != nil {
			return "", &storage.Error{
				Status:  primary.Status,
				Code:    primary.Code,
				Message: fmt.Sprintf("%s; rollback failed and transaction %s remains for retry: %v", primary.Message, rec.ID, recoveryErr),
			}
		}
		return "", primary
	}

	if hadOld {
		if _, err := backend.Mkdir(path.Dir(rec.Backup)); err != nil {
			return abort(err)
		}
		moved, err := backend.MoveTree(destDir, rec.Backup, false)
		if err != nil {
			return abort(err)
		}
		if !moved {
			return abort(&storage.Error{Status: http.StatusNotFound, Code: "not_found", Message: "old target unit disappeared during commit"})
		}
		if record, marshalErr := json.Marshal(trashRecord{
			Original:   destDir,
			DeletedAt:  time.Now().UTC().Format(time.RFC3339),
			GameName:   oldVerified.doc.Unit.Game,
			Platform:   oldVerified.doc.Unit.Platform,
			RomSHA256:  oldVerified.doc.Unit.RomSHA256,
			Unit:       oldVerified.doc.Kind,
			Scope:      scopeFromUnitPath(destDir),
			Version:    oldVerified.doc.Version,
			DeviceID:   oldVerified.doc.DeviceID,
			FileCount:  len(oldVerified.files),
			TotalBytes: oldVerified.total,
			Reason:     "overwrite:" + reason,
			Operator:   "web",
			MetaSHA256: oldMetaHash,
			Verified:   true,
		}); marshalErr == nil {
			_, _ = backend.Put(path.Join(rec.TrashBase, "trash.json"), record)
		}
		rec.Phase = txPhaseOldMoved
		if err := writeTxRecord(backend, rec); err != nil {
			return abort(err)
		}
	}

	moved, err := backend.MoveTree(stageDir, destDir, false)
	if err != nil {
		return abort(err)
	}
	if !moved {
		return abort(&storage.Error{Status: http.StatusInternalServerError, Code: "io", Message: "staged unit could not be published"})
	}
	published, err := readVerifiedUnit(backend, destDir)
	if err != nil {
		return abort(err)
	}
	if !bytes.Equal(published.metaRaw, metaRaw) {
		return abort(integrityError("published meta.json differs from the staged manifest"))
	}
	for name, data := range files {
		if !bytes.Equal(published.files[name], data) {
			return abort(integrityError("published payload %s differs from staged bytes", name))
		}
	}
	if oldVerified != nil {
		snapRec, snapErr := writeUnitSnapshot(backend, oldVerified, destDir, reason)
		if snapErr != nil {
			return abort(snapErr)
		}
		createdSnapshotRoot = snapshotRootPath(destDir, snapRec.ID)
	}
	if err := removeTxRecord(backend, rec.ID); err != nil {
		return abort(err)
	}
	return rec.Backup, nil
}
