package s3

import (
	"bytes"
	"context"
	"crypto/md5"
	"encoding/base64"
	"encoding/xml"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
)

const maxListResponseBytes = 16 << 20

type listBucketResult struct {
	XMLName               xml.Name       `xml:"ListBucketResult"`
	Name                  string         `xml:"Name"`
	Prefix                string         `xml:"Prefix"`
	IsTruncated           bool           `xml:"IsTruncated"`
	NextContinuationToken string         `xml:"NextContinuationToken"`
	Contents              []listObject   `xml:"Contents"`
	CommonPrefixes        []commonPrefix `xml:"CommonPrefixes"`
}

type listObject struct {
	Key          string `xml:"Key"`
	LastModified string `xml:"LastModified"`
	ETag         string `xml:"ETag"`
	Size         int64  `xml:"Size"`
}

type commonPrefix struct {
	Prefix string `xml:"Prefix"`
}

type copyObjectResult struct {
	XMLName      xml.Name `xml:"CopyObjectResult"`
	ETag         string   `xml:"ETag"`
	LastModified string   `xml:"LastModified"`
}

type deleteRequestXML struct {
	XMLName xml.Name          `xml:"Delete"`
	Xmlns   string            `xml:"xmlns,attr"`
	Quiet   bool              `xml:"Quiet"`
	Objects []deleteObjectXML `xml:"Object"`
}

type deleteObjectXML struct {
	Key string `xml:"Key"`
}

type deleteResultXML struct {
	XMLName xml.Name           `xml:"DeleteResult"`
	Deleted []deleteDeletedXML `xml:"Deleted"`
	Errors  []deleteErrorXML   `xml:"Error"`
}

type deleteDeletedXML struct {
	Key string `xml:"Key"`
}

type deleteErrorXML struct {
	Key     string `xml:"Key"`
	Code    string `xml:"Code"`
	Message string `xml:"Message"`
}

type objectInfo struct {
	Size         int64
	ETag         string
	Modified     time.Time
	ModifiedText string
}

type treeItem struct {
	SrcKey  string
	DstKey  string
	SrcInfo objectInfo
}

type pendingTreeMove struct {
	From      string
	To        string
	Items     []treeItem
	Overwrite bool
	Stale     []string
}

type pendingFileMove struct {
	SrcInfo objectInfo
}

func normalizeETag(value string) string {
	value = strings.TrimSpace(value)
	value = strings.TrimPrefix(value, "W/")
	value = strings.TrimPrefix(value, "w/")
	return strings.Trim(value, `"`)
}

func sameObjectInfo(left, right objectInfo) bool {
	leftETag := normalizeETag(left.ETag)
	rightETag := normalizeETag(right.ETag)
	return leftETag != "" && leftETag == rightETag && left.Size == right.Size
}

func formatListModified(raw string) string {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return ""
	}
	for _, layout := range []string{time.RFC3339Nano, time.RFC3339, http.TimeFormat} {
		if parsed, err := time.Parse(layout, raw); err == nil {
			return parsed.UTC().Format(time.RFC3339)
		}
	}
	return raw
}

func baseName(rel string) string {
	if index := strings.LastIndex(rel, "/"); index >= 0 {
		return rel[index+1:]
	}
	return rel
}

func infoFromList(obj listObject) objectInfo {
	return objectInfo{
		Size:         obj.Size,
		ETag:         obj.ETag,
		ModifiedText: formatListModified(obj.LastModified),
	}
}

// ---------------------------------------------------------------------------
// Low-level object operations (caller holds b.mu when needed)

func (b *Backend) headObjectLocked(ctx context.Context, key string) (objectInfo, bool, *storage.Error) {
	resp, err := b.do(ctx, http.MethodHead, key, false, nil, nil, nil)
	if err != nil {
		return objectInfo{}, false, err
	}
	if resp.StatusCode == http.StatusNotFound {
		resp.Body.Close()
		return objectInfo{}, false, nil
	}
	if resp.StatusCode != http.StatusOK {
		return objectInfo{}, false, b.responseError(resp)
	}
	info := objectInfo{ETag: normalizeETag(resp.Header.Get("ETag"))}
	if length := strings.TrimSpace(resp.Header.Get("Content-Length")); length != "" {
		if parsed, parseErr := strconv.ParseInt(length, 10, 64); parseErr == nil {
			info.Size = parsed
		}
	} else if resp.ContentLength >= 0 {
		info.Size = resp.ContentLength
	}
	if modified := strings.TrimSpace(resp.Header.Get("Last-Modified")); modified != "" {
		if parsed, parseErr := http.ParseTime(modified); parseErr == nil {
			info.Modified = parsed.UTC()
			info.ModifiedText = parsed.UTC().Format(time.RFC3339)
		}
	}
	resp.Body.Close()
	return info, true, nil
}

func (b *Backend) listPageLocked(ctx context.Context, prefix, delimiter, token string, maxKeys int) (*listBucketResult, *storage.Error) {
	query := url.Values{}
	query.Set("list-type", "2")
	if prefix != "" {
		query.Set("prefix", prefix)
	}
	if delimiter != "" {
		query.Set("delimiter", delimiter)
	}
	if token != "" {
		query.Set("continuation-token", token)
	}
	if maxKeys > 0 {
		query.Set("max-keys", strconv.Itoa(maxKeys))
	}
	resp, err := b.do(ctx, http.MethodGet, "", true, query, nil, nil)
	if err != nil {
		return nil, err
	}
	if resp.StatusCode != http.StatusOK {
		return nil, b.responseError(resp)
	}
	data, readErr := io.ReadAll(io.LimitReader(resp.Body, maxListResponseBytes))
	resp.Body.Close()
	if readErr != nil {
		return nil, b.transportError(readErr)
	}
	var result listBucketResult
	if err := xml.Unmarshal(data, &result); err != nil {
		return nil, errIO("parse s3 list response: " + b.sanitizeMessage(err.Error()))
	}
	return &result, nil
}

func (b *Backend) listAllObjectsLocked(ctx context.Context, prefix string) ([]listObject, *storage.Error) {
	var objects []listObject
	token := ""
	seenTokens := map[string]bool{}
	for pages := 0; ; pages++ {
		if pages > 1_000_000 {
			return nil, errIO("s3 list response exceeded pagination limit")
		}
		result, err := b.listPageLocked(ctx, prefix, "", token, 0)
		if err != nil {
			return nil, err
		}
		objects = append(objects, result.Contents...)
		if !result.IsTruncated {
			return objects, nil
		}
		next := result.NextContinuationToken
		if next == "" || seenTokens[next] {
			return nil, errIO("s3 list response is truncated without a valid continuation token")
		}
		seenTokens[next] = true
		token = next
	}
}

func (b *Backend) dirExistsLocked(ctx context.Context, cleanRel string) (bool, *storage.Error) {
	if cleanRel == "" {
		return true, nil
	}
	result, err := b.listPageLocked(ctx, b.dirKey(cleanRel), "/", "", 1)
	if err != nil {
		return false, err
	}
	return len(result.Contents) > 0 || len(result.CommonPrefixes) > 0, nil
}

func (b *Backend) putObjectLocked(ctx context.Context, key string, data []byte) *storage.Error {
	resp, err := b.do(ctx, http.MethodPut, key, false, nil, data,
		map[string]string{"Content-Type": "application/octet-stream"})
	if err != nil {
		return err
	}
	if resp.StatusCode != http.StatusOK && resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent {
		return b.responseError(resp)
	}
	resp.Body.Close()
	return nil
}

func (b *Backend) deleteObjectLocked(ctx context.Context, key string) *storage.Error {
	resp, err := b.do(ctx, http.MethodDelete, key, false, nil, nil, nil)
	if err != nil {
		return err
	}
	switch resp.StatusCode {
	case http.StatusOK, http.StatusNoContent, http.StatusAccepted, http.StatusNotFound:
		resp.Body.Close()
		return nil
	}
	return b.responseError(resp)
}

func (b *Backend) copyObjectLocked(ctx context.Context, srcKey, dstKey string) *storage.Error {
	headers := map[string]string{
		"x-amz-copy-source": b.copySourceHeader(srcKey),
	}
	resp, err := b.do(ctx, http.MethodPut, dstKey, false, nil, nil, headers)
	if err != nil {
		return err
	}
	if resp.StatusCode != http.StatusOK {
		return b.responseError(resp)
	}
	data, readErr := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	resp.Body.Close()
	if readErr != nil {
		return b.transportError(readErr)
	}
	trimmed := bytes.TrimSpace(data)
	if len(trimmed) == 0 {
		return nil
	}
	var errDoc s3ErrorDocument
	if xml.Unmarshal(trimmed, &errDoc) == nil && errDoc.Code != "" {
		// S3 can return an embedded error document alongside HTTP 200 for
		// CopyObject.
		return b.mapFailure(200, errDoc.Code, errDoc.Message, resp.Header)
	}
	var result copyObjectResult
	if err := xml.Unmarshal(trimmed, &result); err != nil {
		return errIO("parse s3 copy response: " + b.sanitizeMessage(err.Error()))
	}
	return nil
}

func (b *Backend) deleteObjectsBatchLocked(ctx context.Context, keys []string) (retryKeys []string, unsupported bool, resultErr *storage.Error) {
	doc := deleteRequestXML{
		Xmlns:   "http://s3.amazonaws.com/doc/2006-03-01/",
		Quiet:   false,
		Objects: make([]deleteObjectXML, 0, len(keys)),
	}
	for _, key := range keys {
		doc.Objects = append(doc.Objects, deleteObjectXML{Key: key})
	}
	payload, err := xml.Marshal(doc)
	if err != nil {
		return nil, false, errIO("encode s3 delete request: " + b.sanitizeMessage(err.Error()))
	}
	payload = append([]byte(xml.Header), payload...)
	sum := md5.Sum(payload)
	headers := map[string]string{
		"Content-Type": "application/xml",
		"Content-MD5":  base64.StdEncoding.EncodeToString(sum[:]),
	}
	query := url.Values{}
	query.Set("delete", "")
	resp, err2 := b.do(ctx, http.MethodPost, "", true, query, payload, headers)
	if err2 != nil {
		return nil, false, err2
	}
	unsupportedCodes := map[string]bool{
		"NotImplemented": true, "MethodNotAllowed": true,
		"UnsupportedOperation": true, "XNotImplemented": true,
	}
	if resp.StatusCode == http.StatusNotImplemented || resp.StatusCode == http.StatusMethodNotAllowed {
		resp.Body.Close()
		return nil, true, nil
	}
	if resp.StatusCode == http.StatusBadRequest {
		data, _ := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
		resp.Body.Close()
		code, message := parseErrorDocument(data)
		if unsupportedCodes[code] {
			return nil, true, nil
		}
		return nil, false, b.mapFailure(resp.StatusCode, code, message, resp.Header)
	}
	if resp.StatusCode != http.StatusOK && resp.StatusCode != http.StatusNoContent {
		return nil, false, b.responseError(resp)
	}
	data, readErr := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	resp.Body.Close()
	if readErr != nil {
		return nil, false, b.transportError(readErr)
	}
	trimmed := bytes.TrimSpace(data)
	if len(trimmed) == 0 {
		return nil, false, nil
	}
	var result deleteResultXML
	if err := xml.Unmarshal(trimmed, &result); err != nil {
		code, message := parseErrorDocument(trimmed)
		if code != "" {
			if unsupportedCodes[code] {
				return nil, true, nil
			}
			return nil, false, b.mapFailure(resp.StatusCode, code, message, resp.Header)
		}
		return nil, false, errIO("parse s3 delete response: " + b.sanitizeMessage(err.Error()))
	}
	for _, item := range result.Errors {
		itemCode := strings.TrimSpace(item.Code)
		if itemCode == "NoSuchKey" {
			continue
		}
		if strings.TrimSpace(item.Key) != "" {
			retryKeys = append(retryKeys, item.Key)
		}
	}
	return retryKeys, false, nil
}

func (b *Backend) deleteKeysLocked(ctx context.Context, keys []string) *storage.Error {
	fallback := b.batchDeleteUnsupported
	for start := 0; start < len(keys); {
		if fallback {
			for _, key := range keys[start:] {
				if err := b.deleteObjectLocked(ctx, key); err != nil {
					return err
				}
			}
			return nil
		}
		end := start + 1000
		if end > len(keys) {
			end = len(keys)
		}
		batch := keys[start:end]
		retryKeys, unsupported, err := b.deleteObjectsBatchLocked(ctx, batch)
		if err != nil {
			return err
		}
		if unsupported {
			b.batchDeleteUnsupported = true
			fallback = true
			for _, key := range batch {
				if delErr := b.deleteObjectLocked(ctx, key); delErr != nil {
					return delErr
				}
			}
			start = end
			continue
		}
		for _, key := range retryKeys {
			if delErr := b.deleteObjectLocked(ctx, key); delErr != nil {
				return delErr
			}
		}
		start = end
	}
	return nil
}

// ---------------------------------------------------------------------------
// WebBackend implementation

// Get returns one object's bytes. Missing objects use the same NotFound
// semantics as the local and WebDAV backends.
func (b *Backend) Get(rel string) ([]byte, *storage.Error) {
	b.mu.RLock()
	defer b.mu.RUnlock()
	return b.getLocked(context.Background(), rel)
}

func (b *Backend) getLocked(ctx context.Context, rel string) ([]byte, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return nil, bad
	}
	if clean == "" {
		return nil, errBadPath("cannot read the storage root as a file")
	}
	resp, err := b.do(ctx, http.MethodGet, b.keyFor(clean), false, nil, nil, nil)
	if err != nil {
		return nil, err
	}
	if resp.StatusCode != http.StatusOK {
		return nil, b.responseError(resp)
	}
	defer resp.Body.Close()
	if resp.ContentLength > b.maxBody {
		return nil, errTooLarge(fmt.Sprintf("object exceeds the %d-byte limit", b.maxBody))
	}
	data, readErr := io.ReadAll(io.LimitReader(resp.Body, b.maxBody+1))
	if readErr != nil {
		return nil, b.transportError(readErr)
	}
	if int64(len(data)) > b.maxBody {
		return nil, errTooLarge(fmt.Sprintf("object exceeds the %d-byte limit", b.maxBody))
	}
	return data, nil
}

// List returns one directory's immediate children using paginated
// ListObjectsV2(prefix, delimiter="/"). Directory marker objects are filtered
// out of the result, while still proving that an empty directory exists.
func (b *Backend) List(rel string) ([]storage.Entry, *storage.Error) {
	b.mu.RLock()
	defer b.mu.RUnlock()
	return b.listLocked(context.Background(), rel)
}

func (b *Backend) listLocked(ctx context.Context, rel string) ([]storage.Entry, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return nil, bad
	}
	dirKey := b.dirKey(clean)
	exists := clean == ""
	entries := make([]storage.Entry, 0)
	seen := map[string]bool{}
	token := ""
	seenTokens := map[string]bool{}
	for pages := 0; ; pages++ {
		if pages > 1_000_000 {
			return nil, errIO("s3 list response exceeded pagination limit")
		}
		result, err := b.listPageLocked(ctx, dirKey, "/", token, 0)
		if err != nil {
			return nil, err
		}
		if len(result.Contents) > 0 || len(result.CommonPrefixes) > 0 {
			exists = true
		}
		for _, prefix := range result.CommonPrefixes {
			raw := prefix.Prefix
			if dirKey != "" {
				if !strings.HasPrefix(raw, dirKey) {
					continue
				}
				raw = strings.TrimPrefix(raw, dirKey)
			}
			raw = strings.TrimSuffix(raw, "/")
			if raw == "" {
				continue
			}
			if index := strings.Index(raw, "/"); index >= 0 {
				// Delimiter="/" should only return immediate children; be
				// defensive if a compatible service returns deeper prefixes.
				raw = raw[:index]
			}
			if raw == "" {
				continue
			}
			key := "d:" + raw
			if seen[key] {
				continue
			}
			seen[key] = true
			entries = append(entries, storage.Entry{Name: raw, IsDir: true})
		}
		for _, obj := range result.Contents {
			if obj.Key == dirKey {
				// The directory marker itself.
				exists = true
				continue
			}
			if dirKey != "" && !strings.HasPrefix(obj.Key, dirKey) {
				continue
			}
			suffix := strings.TrimPrefix(obj.Key, dirKey)
			if suffix == "" {
				continue
			}
			if strings.HasSuffix(suffix, "/") {
				// Directory markers are never listed as files.
				exists = true
				continue
			}
			if strings.Contains(suffix, "/") {
				// Not an immediate child.
				continue
			}
			exists = true
			key := "f:" + suffix
			if seen[key] {
				continue
			}
			seen[key] = true
			entries = append(entries, storage.Entry{
				Name:     suffix,
				IsDir:    false,
				Size:     obj.Size,
				Modified: formatListModified(obj.LastModified),
			})
		}
		if !result.IsTruncated {
			break
		}
		next := result.NextContinuationToken
		if next == "" || seenTokens[next] {
			return nil, errIO("s3 list response is truncated without a valid continuation token")
		}
		seenTokens[next] = true
		token = next
	}
	if !exists {
		return nil, errNotFound("directory not found")
	}
	sort.Slice(entries, func(i, j int) bool {
		if entries[i].Name != entries[j].Name {
			return entries[i].Name < entries[j].Name
		}
		return entries[i].IsDir && !entries[j].IsDir
	})
	return entries, nil
}

// Stat returns metadata for one file or directory. Files take precedence over
// directories with the same name.
func (b *Backend) Stat(rel string) (storage.Entry, *storage.Error) {
	b.mu.RLock()
	defer b.mu.RUnlock()
	return b.statLocked(context.Background(), rel)
}

func (b *Backend) statLocked(ctx context.Context, rel string) (storage.Entry, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return storage.Entry{}, bad
	}
	if clean == "" {
		return storage.Entry{Name: "", IsDir: true}, nil
	}
	info, exists, err := b.headObjectLocked(ctx, b.keyFor(clean))
	if err != nil {
		return storage.Entry{}, err
	}
	if exists {
		return storage.Entry{Name: baseName(clean), IsDir: false, Size: info.Size, Modified: info.ModifiedText}, nil
	}
	dirExists, err := b.dirExistsLocked(ctx, clean)
	if err != nil {
		return storage.Entry{}, err
	}
	if !dirExists {
		return storage.Entry{}, errNotFound("object not found")
	}
	modified := ""
	if marker, markerExists, markerErr := b.headObjectLocked(ctx, b.dirKey(clean)); markerErr == nil && markerExists {
		modified = marker.ModifiedText
	}
	return storage.Entry{Name: baseName(clean), IsDir: true, Size: 0, Modified: modified}, nil
}

// Put writes one object. It checks existence first so the caller gets an
// accurate created flag, then replaces the object atomically at the S3 object
// level.
func (b *Backend) Put(rel string, data []byte) (bool, *storage.Error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.putLocked(context.Background(), rel, data)
}

func (b *Backend) putLocked(ctx context.Context, rel string, data []byte) (bool, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return false, bad
	}
	if clean == "" {
		return false, errBadPath("cannot write the storage root")
	}
	if int64(len(data)) > b.maxBody {
		return false, errTooLarge(fmt.Sprintf("object exceeds the %d-byte limit", b.maxBody))
	}
	key := b.keyFor(clean)
	_, exists, err := b.headObjectLocked(ctx, key)
	if err != nil {
		return false, err
	}
	if err := b.putObjectLocked(ctx, key, data); err != nil {
		return false, err
	}
	return !exists, nil
}

// Mkdir writes zero-byte directory marker objects for every missing level and
// returns created=true only when the target directory did not exist before.
func (b *Backend) Mkdir(rel string) (bool, *storage.Error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.mkdirLocked(context.Background(), rel)
}

func (b *Backend) mkdirLocked(ctx context.Context, rel string) (bool, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return false, bad
	}
	if clean == "" {
		return false, nil
	}
	// A regular file occupying the exact path is a conflict.
	if _, fileExists, err := b.headObjectLocked(ctx, b.keyFor(clean)); err != nil {
		return false, err
	} else if fileExists {
		return false, errConflict("path exists and is not a directory")
	}
	existed, err := b.dirExistsLocked(ctx, clean)
	if err != nil {
		return false, err
	}
	parts := strings.Split(clean, "/")
	current := ""
	for _, part := range parts {
		if current == "" {
			current = part
		} else {
			current = current + "/" + part
		}
		markerKey := b.dirKey(current)
		_, markerExists, headErr := b.headObjectLocked(ctx, markerKey)
		if headErr != nil {
			return false, headErr
		}
		if markerExists {
			continue
		}
		if putErr := b.putObjectLocked(ctx, markerKey, []byte{}); putErr != nil {
			return false, putErr
		}
	}
	return !existed, nil
}

// Move copies one object with CopyObject and then deletes the source. Missing
// sources return (false, nil), matching the WebDAV backend. An interrupted
// copy+delete is tracked in memory so a retry finishes the operation without
// weakening the overwrite=false conflict rule for unrelated destinations.
func (b *Backend) Move(from, to string, overwrite bool) (bool, *storage.Error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.moveLocked(context.Background(), from, to, overwrite)
}

func (b *Backend) moveLocked(ctx context.Context, from, to string, overwrite bool) (bool, *storage.Error) {
	source, bad := cleanRel(from)
	if bad != nil {
		return false, bad
	}
	target, bad := cleanRel(to)
	if bad != nil {
		return false, bad
	}
	if source == "" || target == "" {
		return false, errBadPath("cannot move the storage root")
	}
	if source == target {
		return false, errBadPath("source and destination must be different")
	}
	srcKey := b.keyFor(source)
	dstKey := b.keyFor(target)
	srcInfo, srcExists, err := b.headObjectLocked(ctx, srcKey)
	if err != nil {
		return false, err
	}
	filePair := srcKey + "\x00" + dstKey
	if !srcExists {
		delete(b.pendingFiles, filePair)
		return false, nil
	}
	pending := b.pendingFiles[filePair]
	dstInfo, dstExists, err := b.headObjectLocked(ctx, dstKey)
	if err != nil {
		return false, err
	}
	if pending != nil {
		if dstExists && sameObjectInfo(pending.SrcInfo, dstInfo) {
			if delErr := b.deleteObjectLocked(ctx, srcKey); delErr != nil {
				return false, delErr
			}
			delete(b.pendingFiles, filePair)
			return true, nil
		}
		// The prior attempt did not leave a usable destination copy; forget it
		// and fall back to normal conflict/copy handling.
		delete(b.pendingFiles, filePair)
	}
	if dstExists {
		if !overwrite {
			return false, errConflict("destination already exists")
		}
	} else {
		destIsDir, dirErr := b.dirExistsLocked(ctx, target)
		if dirErr != nil {
			return false, dirErr
		}
		if destIsDir {
			return false, errConflict("destination already exists")
		}
	}
	// Remember the source fingerprint before copying so a retry after a lost
	// response or failed delete can recognize its own destination copy.
	b.pendingFiles[filePair] = &pendingFileMove{SrcInfo: srcInfo}
	if err := b.copyObjectLocked(ctx, srcKey, dstKey); err != nil {
		return false, err
	}
	if err := b.deleteObjectLocked(ctx, srcKey); err != nil {
		return false, err
	}
	delete(b.pendingFiles, filePair)
	return true, nil
}

// MoveTree moves a single object or a directory tree. All objects (including
// nested directory markers) are copied first; only after every copy succeeds
// are excess destination objects (when overwrite=true) and source objects
// removed. A partial failure leaves enough information for a retry to resume.
func (b *Backend) MoveTree(from, to string, overwrite bool) (bool, *storage.Error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.moveTreeLocked(context.Background(), from, to, overwrite)
}

func pendingTreeKey(from, to string) string {
	return from + "\x00" + to
}

func (b *Backend) resumePendingMoveLocked(ctx context.Context, pending *pendingTreeMove) (bool, bool, *storage.Error) {
	srcFileKey := b.keyFor(pending.From)
	dstFileKey := b.keyFor(pending.To)
	srcFileInfo, srcFileExists, err := b.headObjectLocked(ctx, srcFileKey)
	if err != nil {
		return true, false, err
	}
	srcDirObjects, err := b.listAllObjectsLocked(ctx, b.dirKey(pending.From))
	if err != nil {
		return true, false, err
	}
	existingSource := map[string]objectInfo{}
	if srcFileExists {
		existingSource[srcFileKey] = srcFileInfo
	}
	for _, obj := range srcDirObjects {
		existingSource[obj.Key] = infoFromList(obj)
	}
	knownSource := map[string]treeItem{}
	for _, item := range pending.Items {
		knownSource[item.SrcKey] = item
	}
	for key := range existingSource {
		if _, ok := knownSource[key]; !ok {
			// The source tree changed underneath us; let the caller fall back
			// to a fresh move rather than guessing.
			return false, false, nil
		}
	}

	dstFileInfo, dstFileExists, err := b.headObjectLocked(ctx, dstFileKey)
	if err != nil {
		return true, false, err
	}
	dstDirObjects, err := b.listAllObjectsLocked(ctx, b.dirKey(pending.To))
	if err != nil {
		return true, false, err
	}
	existingDest := map[string]objectInfo{}
	if dstFileExists {
		existingDest[dstFileKey] = dstFileInfo
	}
	for _, obj := range dstDirObjects {
		existingDest[obj.Key] = infoFromList(obj)
	}
	for _, item := range pending.Items {
		if dstInfo, ok := existingDest[item.DstKey]; ok {
			if sameObjectInfo(item.SrcInfo, dstInfo) {
				continue
			}
			// The destination was modified since the partial copy; recopy it
			// when the source is still available, otherwise fail loudly.
			if _, srcOK := existingSource[item.SrcKey]; !srcOK {
				return true, false, errIO("s3 move cannot be resumed: destination differs and source is missing")
			}
		} else if _, srcOK := existingSource[item.SrcKey]; !srcOK {
			return true, false, errIO("s3 move cannot be resumed: source and destination are both missing an object")
		}
		if copyErr := b.copyObjectLocked(ctx, item.SrcKey, item.DstKey); copyErr != nil {
			return true, false, copyErr
		}
	}
	if pending.Overwrite {
		for _, staleKey := range pending.Stale {
			if delErr := b.deleteObjectLocked(ctx, staleKey); delErr != nil {
				return true, false, delErr
			}
		}
	}
	for _, item := range pending.Items {
		if _, ok := existingSource[item.SrcKey]; !ok {
			continue
		}
		if delErr := b.deleteObjectLocked(ctx, item.SrcKey); delErr != nil {
			return true, false, delErr
		}
	}
	delete(b.pendingMoves, pendingTreeKey(pending.From, pending.To))
	return true, true, nil
}

func (b *Backend) moveTreeLocked(ctx context.Context, from, to string, overwrite bool) (bool, *storage.Error) {
	source, bad := cleanRel(from)
	if bad != nil {
		return false, bad
	}
	target, bad := cleanRel(to)
	if bad != nil {
		return false, bad
	}
	if source == "" || target == "" {
		return false, errBadPath("cannot move the storage root")
	}
	if source == target {
		return false, errBadPath("source and destination must be different")
	}
	if strings.HasPrefix(target, source+"/") || strings.HasPrefix(source, target+"/") {
		return false, errBadPath("source and destination trees must not overlap")
	}

	key := pendingTreeKey(source, target)
	if pending := b.pendingMoves[key]; pending != nil {
		handled, moved, resumeErr := b.resumePendingMoveLocked(ctx, pending)
		if handled {
			if resumeErr != nil {
				return false, resumeErr
			}
			return moved, nil
		}
		delete(b.pendingMoves, key)
	}

	srcFileKey := b.keyFor(source)
	dstFileKey := b.keyFor(target)
	srcDirPrefix := b.dirKey(source)
	dstDirPrefix := b.dirKey(target)

	srcFileInfo, srcFileExists, err := b.headObjectLocked(ctx, srcFileKey)
	if err != nil {
		return false, err
	}
	srcDirObjects, err := b.listAllObjectsLocked(ctx, srcDirPrefix)
	if err != nil {
		return false, err
	}
	if !srcFileExists && len(srcDirObjects) == 0 {
		return false, nil
	}

	items := make([]treeItem, 0, len(srcDirObjects)+1)
	if srcFileExists {
		items = append(items, treeItem{SrcKey: srcFileKey, DstKey: dstFileKey, SrcInfo: srcFileInfo})
	}
	for _, obj := range srcDirObjects {
		suffix := strings.TrimPrefix(obj.Key, srcDirPrefix)
		items = append(items, treeItem{
			SrcKey:  obj.Key,
			DstKey:  dstDirPrefix + suffix,
			SrcInfo: infoFromList(obj),
		})
	}

	dstFileInfo, dstFileExists, err := b.headObjectLocked(ctx, dstFileKey)
	if err != nil {
		return false, err
	}
	dstDirObjects, err := b.listAllObjectsLocked(ctx, dstDirPrefix)
	if err != nil {
		return false, err
	}
	dstMap := map[string]objectInfo{}
	if dstFileExists {
		dstMap[dstFileKey] = dstFileInfo
	}
	for _, obj := range dstDirObjects {
		dstMap[obj.Key] = infoFromList(obj)
	}

	mappedDest := map[string]bool{}
	for _, item := range items {
		mappedDest[item.DstKey] = true
	}
	extraDest := make([]string, 0)
	for key := range dstMap {
		if !mappedDest[key] {
			extraDest = append(extraDest, key)
		}
	}
	sort.Strings(extraDest)
	if !overwrite && len(dstMap) > 0 {
		return false, errConflict("destination already exists")
	}

	// Record the operation before mutating the destination so any failure in
	// the copy, stale-delete or source-delete phases can be resumed by a retry.
	pending := &pendingTreeMove{
		From: source, To: target, Items: items, Overwrite: overwrite, Stale: extraDest,
	}
	b.pendingMoves[key] = pending

	// Copy everything first. Identical destinations (when overwriting) are
	// skipped.
	for _, item := range items {
		if dstInfo, ok := dstMap[item.DstKey]; ok && sameObjectInfo(item.SrcInfo, dstInfo) {
			continue
		}
		if copyErr := b.copyObjectLocked(ctx, item.SrcKey, item.DstKey); copyErr != nil {
			return false, copyErr
		}
	}

	if overwrite {
		for _, staleKey := range extraDest {
			if delErr := b.deleteObjectLocked(ctx, staleKey); delErr != nil {
				return false, delErr
			}
		}
	}

	for _, item := range items {
		if delErr := b.deleteObjectLocked(ctx, item.SrcKey); delErr != nil {
			return false, delErr
		}
	}
	delete(b.pendingMoves, key)
	return true, nil
}

// RemoveTree deletes one object or every object under the directory prefix,
// including directory markers. Missing paths return (false, nil).
func (b *Backend) RemoveTree(rel string) (bool, *storage.Error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.removeTreeLocked(context.Background(), rel)
}

func (b *Backend) removeTreeLocked(ctx context.Context, rel string) (bool, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return false, bad
	}
	if clean == "" {
		return false, errBadPath("cannot delete the storage root")
	}
	keys := make([]string, 0)
	if _, exists, err := b.headObjectLocked(ctx, b.keyFor(clean)); err != nil {
		return false, err
	} else if exists {
		keys = append(keys, b.keyFor(clean))
	}
	objects, err := b.listAllObjectsLocked(ctx, b.dirKey(clean))
	if err != nil {
		return false, err
	}
	for _, obj := range objects {
		keys = append(keys, obj.Key)
	}
	if len(keys) == 0 {
		return false, nil
	}
	if err := b.deleteKeysLocked(ctx, keys); err != nil {
		return false, err
	}
	return true, nil
}
