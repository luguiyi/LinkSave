// Package webdav implements a small, root-confined WebDAV client for the
// server's read-only/web-admin views. It intentionally exposes only the
// LinkSave object operations the web console needs.
package webdav

import (
	"bytes"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"path"
	"strconv"
	"strings"
	"time"
	"unicode"

	"github.com/luguiyi/linksave-server/internal/storage"
)

// Config describes one WebDAV backend. URL is the collection that contains
// layout.json (for example https://cloud/dav/linksave).
type Config struct {
	URL      string
	Username string
	Password string
	Timeout  time.Duration
	MaxBody  int64
}

// Backend is a root-confined WebDAV client.
type Backend struct {
	base     *url.URL
	username string
	password string
	client   *http.Client
	maxBody  int64
}

// New validates cfg and returns a client.
func New(cfg Config) (*Backend, error) {
	raw := strings.TrimSpace(cfg.URL)
	if raw == "" {
		return nil, errors.New("webdav url is required")
	}
	parsed, err := url.Parse(raw)
	if err != nil {
		return nil, fmt.Errorf("parse webdav url: %w", err)
	}
	if parsed.Scheme != "http" && parsed.Scheme != "https" {
		return nil, errors.New("webdav url must use http or https")
	}
	if parsed.Host == "" {
		return nil, errors.New("webdav url has no host")
	}
	if parsed.User != nil {
		return nil, errors.New("webdav url must not contain credentials; use username/password_env")
	}
	if parsed.RawQuery != "" || parsed.Fragment != "" {
		return nil, errors.New("webdav url must not contain a query or fragment")
	}
	parsed.Path = strings.TrimRight(parsed.Path, "/")
	if cfg.Timeout <= 0 {
		cfg.Timeout = 30 * time.Second
	}
	if cfg.MaxBody <= 0 {
		cfg.MaxBody = 64 << 20
	}
	backend := &Backend{
		base:     parsed,
		username: cfg.Username,
		password: cfg.Password,
		maxBody:  cfg.MaxBody,
	}
	backend.client = &http.Client{
		Timeout: cfg.Timeout,
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if len(via) >= 6 {
				return errors.New("too many redirects")
			}
			if req.URL.Host != backend.base.Host {
				return errors.New("cross-host redirect refused")
			}
			return nil
		},
	}
	return backend, nil
}

// Root returns the configured collection URL (without credentials).
func (b *Backend) Root() string { return b.base.String() }

// MaxBody returns the configured per-object limit.
func (b *Backend) MaxBody() int64 { return b.maxBody }

// Get returns one object's bytes.
func (b *Backend) Get(rel string) ([]byte, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return nil, bad
	}
	if clean == "" {
		return nil, errBad("cannot read the collection root as a file")
	}
	req, err := http.NewRequest(http.MethodGet, b.objectURL(clean, false).String(), nil)
	if err != nil {
		return nil, errIO(err.Error())
	}
	b.authorize(req)
	resp, err := b.client.Do(req)
	if err != nil {
		return nil, errIO(err.Error())
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return nil, responseError(resp)
	}
	data, readErr := io.ReadAll(io.LimitReader(resp.Body, b.maxBody+1))
	if readErr != nil {
		return nil, errIO(readErr.Error())
	}
	if int64(len(data)) > b.maxBody {
		return nil, &storage.Error{Status: 413, Code: "body_too_large",
			Message: fmt.Sprintf("object exceeds the %d-byte limit", b.maxBody)}
	}
	return data, nil
}

// List returns one collection's immediate children.
func (b *Backend) List(rel string) ([]storage.Entry, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return nil, bad
	}
	body := []byte(`<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/></d:prop>
</d:propfind>`)
	req, err := http.NewRequest("PROPFIND", b.objectURL(clean, true).String(), bytes.NewReader(body))
	if err != nil {
		return nil, errIO(err.Error())
	}
	req.Header.Set("Depth", "1")
	req.Header.Set("Content-Type", "application/xml; charset=utf-8")
	b.authorize(req)
	resp, err := b.client.Do(req)
	if err != nil {
		return nil, errIO(err.Error())
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusMultiStatus && resp.StatusCode != http.StatusOK {
		return nil, responseError(resp)
	}
	entries, parseErr := parseList(resp.Body, b.base.Path, clean)
	if parseErr != nil {
		return nil, errIO(parseErr.Error())
	}
	return entries, nil
}

// Put writes one object (the parent collection must already exist).
func (b *Backend) Put(rel string, data []byte) (bool, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return false, bad
	}
	if clean == "" {
		return false, errBad("cannot write the collection root")
	}
	if int64(len(data)) > b.maxBody {
		return false, &storage.Error{Status: 413, Code: "body_too_large",
			Message: fmt.Sprintf("object exceeds the %d-byte limit", b.maxBody)}
	}
	req, err := http.NewRequest(http.MethodPut, b.objectURL(clean, false).String(), bytes.NewReader(data))
	if err != nil {
		return false, errIO(err.Error())
	}
	req.Header.Set("Content-Type", "application/octet-stream")
	b.authorize(req)
	resp, err := b.client.Do(req)
	if err != nil {
		return false, errIO(err.Error())
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusCreated && resp.StatusCode != http.StatusNoContent && resp.StatusCode != http.StatusOK {
		return false, responseError(resp)
	}
	return resp.StatusCode == http.StatusCreated, nil
}

// Mkdir creates a collection and its missing parents.
func (b *Backend) Mkdir(rel string) (bool, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return false, bad
	}
	if clean == "" {
		return false, nil
	}
	parts := strings.Split(clean, "/")
	current := ""
	created := false
	for _, part := range parts {
		current = path.Join(current, part)
		req, err := http.NewRequest("MKCOL", b.objectURL(current, true).String(), nil)
		if err != nil {
			return created, errIO(err.Error())
		}
		b.authorize(req)
		resp, err := b.client.Do(req)
		if err != nil {
			return created, errIO(err.Error())
		}
		resp.Body.Close()
		switch resp.StatusCode {
		case http.StatusCreated:
			created = true
		case http.StatusOK, http.StatusNoContent:
		case http.StatusMethodNotAllowed:
			// Most servers use 405 for an existing collection.
		default:
			return created, responseError(resp)
		}
	}
	return created, nil
}

// MoveTree renames an object or collection.
func (b *Backend) MoveTree(from, to string, overwrite bool) (bool, *storage.Error) {
	return b.Move(from, to, overwrite)
}

// Move renames an object or collection.
func (b *Backend) Move(from, to string, overwrite bool) (bool, *storage.Error) {
	source, bad := cleanRel(from)
	if bad != nil {
		return false, bad
	}
	target, bad := cleanRel(to)
	if bad != nil {
		return false, bad
	}
	if source == "" || target == "" {
		return false, errBad("cannot move the collection root")
	}
	req, err := http.NewRequest("MOVE", b.objectURL(source, false).String(), nil)
	if err != nil {
		return false, errIO(err.Error())
	}
	req.Header.Set("Destination", b.objectURL(target, false).String())
	if overwrite {
		req.Header.Set("Overwrite", "T")
	} else {
		req.Header.Set("Overwrite", "F")
	}
	b.authorize(req)
	resp, err := b.client.Do(req)
	if err != nil {
		return false, errIO(err.Error())
	}
	defer resp.Body.Close()
	switch resp.StatusCode {
	case http.StatusCreated, http.StatusNoContent, http.StatusOK:
		return true, nil
	case http.StatusNotFound:
		return false, nil
	default:
		return false, responseError(resp)
	}
}

// RemoveTree deletes one object or collection tree. false means it was absent.
func (b *Backend) RemoveTree(rel string) (bool, *storage.Error) {
	clean, bad := cleanRel(rel)
	if bad != nil {
		return false, bad
	}
	if clean == "" {
		return false, errBad("cannot delete the collection root")
	}
	req, err := http.NewRequest(http.MethodDelete, b.objectURL(clean, false).String(), nil)
	if err != nil {
		return false, errIO(err.Error())
	}
	b.authorize(req)
	resp, err := b.client.Do(req)
	if err != nil {
		return false, errIO(err.Error())
	}
	defer resp.Body.Close()
	switch resp.StatusCode {
	case http.StatusOK, http.StatusNoContent, http.StatusAccepted:
		return true, nil
	case http.StatusNotFound:
		return false, nil
	default:
		return false, responseError(resp)
	}
}

func (b *Backend) authorize(req *http.Request) {
	if b.username != "" || b.password != "" {
		req.SetBasicAuth(b.username, b.password)
	}
}

func (b *Backend) objectURL(rel string, collection bool) *url.URL {
	joined := path.Join("/", b.base.Path, rel)
	if collection {
		joined = strings.TrimRight(joined, "/") + "/"
	}
	u := *b.base
	u.Path = joined
	u.RawPath = ""
	u.RawQuery = ""
	u.Fragment = ""
	return &u
}

func cleanRel(rel string) (string, *storage.Error) {
	rel = strings.TrimSpace(rel)
	if rel == "" {
		return "", nil
	}
	if strings.HasPrefix(rel, "/") || strings.HasPrefix(rel, `\`) {
		return "", errBad("object path must be relative")
	}
	for _, r := range rel {
		if r == 0 || unicode.IsControl(r) {
			return "", errBad("object path contains a control character")
		}
	}
	parts := strings.Split(rel, "/")
	for _, part := range parts {
		if part == "" || part == "." || part == ".." {
			return "", errBad("object path contains an empty or traversal segment")
		}
		if strings.Contains(part, `\`) {
			return "", errBad("object path must use forward slashes")
		}
	}
	return strings.Join(parts, "/"), nil
}

func errBad(msg string) *storage.Error {
	return &storage.Error{Status: 400, Code: "bad_path", Message: msg}
}

func errIO(msg string) *storage.Error {
	return &storage.Error{Status: 500, Code: "io", Message: msg}
}

func responseError(resp *http.Response) *storage.Error {
	message := fmt.Sprintf("webdav %s", resp.Status)
	switch resp.StatusCode {
	case http.StatusUnauthorized:
		return &storage.Error{Status: 403, Code: "auth", Message: "webdav authentication failed"}
	case http.StatusForbidden:
		return &storage.Error{Status: 403, Code: "forbidden", Message: "webdav access forbidden"}
	case http.StatusNotFound:
		return &storage.Error{Status: 404, Code: "not_found", Message: "webdav object not found"}
	case http.StatusConflict, http.StatusPreconditionFailed, http.StatusLocked:
		return &storage.Error{Status: 409, Code: "conflict", Message: message}
	case http.StatusRequestEntityTooLarge:
		return &storage.Error{Status: 413, Code: "body_too_large", Message: message}
	default:
		return &storage.Error{Status: 500, Code: "io", Message: message}
	}
}

type multistatus struct {
	Responses []davResponse `xml:"response"`
}

type davResponse struct {
	Href      string        `xml:"href"`
	Status    string        `xml:"status"`
	Propstats []davPropstat `xml:"propstat"`
}

type davPropstat struct {
	Status string  `xml:"status"`
	Prop   davProp `xml:"prop"`
}

type davProp struct {
	ResourceType davResourceType `xml:"resourcetype"`
	Length       string          `xml:"getcontentlength"`
	Modified     string          `xml:"getlastmodified"`
}

type davResourceType struct {
	Collection *struct{} `xml:"collection"`
}

func parseList(r io.Reader, basePath, requestRel string) ([]storage.Entry, error) {
	var doc multistatus
	decoder := xml.NewDecoder(io.LimitReader(r, 8<<20))
	if err := decoder.Decode(&doc); err != nil {
		return nil, err
	}
	base := path.Clean("/" + strings.TrimPrefix(basePath, "/"))
	entries := make([]storage.Entry, 0, len(doc.Responses))
	for _, response := range doc.Responses {
		hrefPath, err := hrefToPath(response.Href)
		if err != nil {
			continue
		}
		decoded, err := url.PathUnescape(hrefPath)
		if err != nil {
			decoded = hrefPath
		}
		decoded = path.Clean("/" + strings.TrimPrefix(decoded, "/"))
		if !strings.HasPrefix(decoded, base) {
			continue
		}
		rel := strings.TrimPrefix(decoded, base)
		rel = strings.Trim(rel, "/")
		if rel == "" {
			continue
		}
		// Depth:1 responses should be immediate children; skip any server
		// that returns deeper paths.
		if requestRel != "" && !strings.HasPrefix(rel, requestRel+"/") {
			continue
		}
		name := path.Base(rel)
		if name == "" || name == "." || name == ".." {
			continue
		}
		prop := firstProp(response.Propstats)
		entry := storage.Entry{
			Name:  name,
			IsDir: prop.ResourceType.Collection != nil || strings.HasSuffix(response.Href, "/"),
		}
		if size, err := strconv.ParseInt(strings.TrimSpace(prop.Length), 10, 64); err == nil {
			entry.Size = size
		}
		if modified, err := http.ParseTime(strings.TrimSpace(prop.Modified)); err == nil {
			entry.Modified = modified.UTC().Format(time.RFC3339)
		}
		entries = append(entries, entry)
	}
	return entries, nil
}

func firstProp(stats []davPropstat) davProp {
	for _, stat := range stats {
		if stat.Status == "" || strings.Contains(stat.Status, " 200 ") {
			return stat.Prop
		}
	}
	if len(stats) > 0 {
		return stats[0].Prop
	}
	return davProp{}
}

func hrefToPath(href string) (string, error) {
	href = strings.TrimSpace(href)
	if href == "" {
		return "", errors.New("empty href")
	}
	parsed, err := url.Parse(href)
	if err != nil {
		return "", err
	}
	if parsed.Path == "" {
		return "", errors.New("href has no path")
	}
	return parsed.Path, nil
}
