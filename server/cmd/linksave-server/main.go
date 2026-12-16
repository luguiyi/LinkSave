// Command linksave-server is the optional HTTP backend for LinkSave.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/luguiyi/linksave-server/internal/auth"
	"github.com/luguiyi/linksave-server/internal/httpapi"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/s3"
	"github.com/luguiyi/linksave-server/internal/storage"
	"github.com/luguiyi/linksave-server/internal/webdav"
)

func main() {
	allowAnonymousDefault, boolErr := strconv.ParseBool(envOr("LINKSAVE_SERVER_ALLOW_ANONYMOUS", "false"))
	if boolErr != nil {
		log.Fatalf("invalid LINKSAVE_SERVER_ALLOW_ANONYMOUS: %v", boolErr)
	}
	var (
		listen         = envOr("LINKSAVE_SERVER_LISTEN", "127.0.0.1:8788")
		root           = envOr("LINKSAVE_SERVER_ROOT", "./linksave-data")
		username       = envOr("LINKSAVE_SERVER_USERNAME", "")
		password       = envOr("LINKSAVE_SERVER_PASSWORD", "")
		maxBodyS       = envOr("LINKSAVE_SERVER_MAX_BODY", "67108864")
		cert           = envOr("LINKSAVE_SERVER_CERT", "")
		key            = envOr("LINKSAVE_SERVER_KEY", "")
		indexPath      = envOr("LINKSAVE_SERVER_INDEX", "")
		librariesPath  = envOr("LINKSAVE_SERVER_LIBRARIES", "")
		backendsPath   = envOr("LINKSAVE_SERVER_BACKENDS", "")
		usersDB        = envOr("LINKSAVE_SERVER_USERS_DB", "")
		usersRoot      = envOr("LINKSAVE_SERVER_USERS_ROOT", "")
		allowAnonymous = allowAnonymousDefault
		showVer        = false
	)
	flag.StringVar(&listen, "listen", listen, "listen address, e.g. 0.0.0.0:8788")
	flag.StringVar(&root, "root", root, "local storage root directory")
	flag.StringVar(&username, "username", username, "HTTP Basic username (empty disables auth)")
	flag.StringVar(&password, "password", password, "HTTP Basic password (prefer LINKSAVE_SERVER_PASSWORD)")
	flag.StringVar(&maxBodyS, "max-body", maxBodyS, "maximum object size in bytes")
	flag.StringVar(&cert, "tls-cert", cert, "TLS certificate PEM (with -tls-key)")
	flag.StringVar(&key, "tls-key", key, "TLS private key PEM (with -tls-cert)")
	flag.StringVar(&indexPath, "index", indexPath, "SQLite index file (default: next to the executable; 'off' disables)")
	flag.StringVar(&librariesPath, "libraries", librariesPath, "storage libraries JSON file (WebDAV/S3 libraries; local is automatic)")
	flag.StringVar(&backendsPath, "backends", backendsPath, "deprecated alias for -libraries")
	flag.StringVar(&usersDB, "users-db", usersDB, "users/sessions SQLite file (enables multi-user web login)")
	flag.StringVar(&usersRoot, "users-root", usersRoot, "root directory for normal-user local libraries")
	flag.BoolVar(&allowAnonymous, "allow-anonymous", allowAnonymous, "explicitly allow unauthenticated access on a non-loopback listen address")
	flag.BoolVar(&showVer, "version", false, "print the server version and exit")
	flag.Parse()

	if showVer {
		fmt.Printf("linksave-server %s\n", httpapi.Version)
		return
	}
	maxBody, err := strconv.ParseInt(strings.TrimSpace(maxBodyS), 10, 64)
	if err != nil || maxBody <= 0 {
		log.Fatalf("invalid -max-body %q", maxBodyS)
	}
	store, err := storage.New(root, maxBody)
	if err != nil {
		log.Fatalf("open storage root: %v", err)
	}
	if (cert == "") != (key == "") {
		log.Fatalf("both -tls-cert and -tls-key are required for TLS")
	}

	logger := log.New(os.Stdout, "linksave-server: ", log.LstdFlags|log.LUTC)

	var index *indexdb.Index
	indexPath = strings.TrimSpace(indexPath)
	if strings.EqualFold(indexPath, "off") {
		logger.Printf("sqlite index disabled by -index off")
		indexPath = ""
	} else if indexPath == "" {
		executable, exeErr := os.Executable()
		if exeErr != nil {
			logger.Printf("sqlite index disabled: cannot locate executable: %v", exeErr)
		} else {
			indexPath = filepath.Join(filepath.Dir(executable), storage.IndexFileName)
		}
	}
	if indexPath != "" {
		opened, openErr := indexdb.Open(indexPath, store, indexdb.Options{Logger: logger})
		if openErr != nil {
			logger.Printf("sqlite index disabled: %v", openErr)
		} else {
			index = opened
			logger.Printf("sqlite index: %s", indexPath)
			defer func() {
				if closeErr := index.Close(); closeErr != nil {
					logger.Printf("close sqlite index: %v", closeErr)
				}
			}()
		}
	}

	userIndexDir := ""
	var userStore *auth.Store
	usersDB = strings.TrimSpace(usersDB)
	if usersDB != "" {
		usersRoot = strings.TrimSpace(usersRoot)
		if usersRoot == "" {
			usersRoot = filepath.Join(filepath.Dir(usersDB), "users")
		}
		if pathsOverlap(root, usersRoot) {
			log.Fatalf("users root %q must not overlap the admin storage root %q", usersRoot, root)
		}
		if pathsOverlap(root, usersDB) {
			log.Fatalf("users database %q must be outside the storage root %q", usersDB, root)
		}
		if err := os.MkdirAll(usersRoot, 0o700); err != nil {
			log.Fatalf("create users root: %v", err)
		}
		userStore, err = auth.Open(usersDB)
		if err != nil {
			log.Fatalf("open users database: %v", err)
		}
		defer func() {
			if closeErr := userStore.Close(); closeErr != nil {
				logger.Printf("close users database: %v", closeErr)
			}
		}()
		count, countErr := userStore.Count()
		if countErr != nil {
			log.Fatalf("count users: %v", countErr)
		}
		if count == 0 {
			if strings.TrimSpace(username) == "" || password == "" {
				log.Fatalf("users database %q is empty; set -username/-password (or LINKSAVE_SERVER_USERNAME/PASSWORD) to bootstrap the administrator", usersDB)
			}
			if _, bootErr := userStore.BootstrapAdmin(username, password, "local", root); bootErr != nil {
				log.Fatalf("bootstrap administrator: %v", bootErr)
			}
			logger.Printf("bootstrapped administrator %q", strings.TrimSpace(username))
		}
		users, listErr := userStore.List()
		if listErr != nil {
			log.Fatalf("list users: %v", listErr)
		}
		hasAdmin := false
		for _, account := range users {
			if account.Role == auth.RoleAdmin {
				hasAdmin = true
				break
			}
		}
		if !hasAdmin {
			log.Fatalf("users database %q has no administrator", usersDB)
		}
		if indexPath != "" {
			userIndexDir = filepath.Dir(indexPath)
		}
		logger.Printf("multi-user mode: %d user(s), users root %s", len(users), usersRoot)
	}
	authEnabled := userStore != nil || strings.TrimSpace(username) != ""
	if !authEnabled {
		if listenErr := validateListenSecurity(listen, false, allowAnonymous); listenErr != nil {
			log.Fatal(listenErr)
		}
		if allowAnonymous {
			logger.Printf("warning: explicit anonymous mode; archive read/write is allowed without authentication (listen=%s)", listen)
		} else {
			logger.Printf("warning: authentication is disabled; archive access is limited to loopback (listen=%s)", listen)
		}
	} else if allowAnonymous {
		logger.Printf("warning: -allow-anonymous is set but authentication is enabled; anonymous access is not enabled")
	}

	var webBackends []httpapi.WebBackendConfig
	var webIndexes []*indexdb.Index
	explicitConfigPath := strings.TrimSpace(librariesPath)
	if explicitConfigPath == "" {
		explicitConfigPath = strings.TrimSpace(backendsPath)
	}
	librariesConfigPath := explicitConfigPath
	if librariesConfigPath == "" {
		librariesConfigPath = defaultLibrariesPath(root, usersDB)
	}
	loadConfig := explicitConfigPath != ""
	if !loadConfig {
		if _, statErr := os.Stat(librariesConfigPath); statErr == nil {
			loadConfig = true
		}
	}
	if loadConfig {
		opened, indexes, openErr := loadWebBackends(librariesConfigPath, indexPath, maxBody, logger)
		if openErr != nil {
			logger.Fatalf("load storage libraries: %v", openErr)
		}
		webBackends = opened
		webIndexes = indexes
		for _, openedIndex := range webIndexes {
			defer func(current *indexdb.Index) {
				if closeErr := current.Close(); closeErr != nil {
					logger.Printf("close sqlite index: %v", closeErr)
				}
			}(openedIndex)
		}
		logger.Printf("web console remote libraries: %d", len(webBackends))
	}

	webDAVIndexDir := ""
	if indexPath != "" {
		webDAVIndexDir = filepath.Dir(indexPath)
	}
	handler := httpapi.New(httpapi.Config{
		Store:          store,
		Index:          index,
		Username:       strings.TrimSpace(username),
		Password:       password,
		Logger:         logger,
		WebBackends:    webBackends,
		Users:          userStore,
		UsersRoot:      usersRoot,
		UserIndexDir:   userIndexDir,
		LibrariesPath:  librariesConfigPath,
		WebDAVIndexDir: webDAVIndexDir,
	})
	server := &http.Server{
		Addr:              listen,
		Handler:           handler,
		ReadHeaderTimeout: 10 * time.Second,
		ReadTimeout:       60 * time.Second,
		WriteTimeout:      60 * time.Second,
		IdleTimeout:       120 * time.Second,
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	errCh := make(chan error, 1)
	go func() {
		logger.Printf("listening on %s root=%s tls=%t auth=%t", listen, store.Root(), cert != "", authEnabled)
		if cert != "" {
			errCh <- server.ListenAndServeTLS(cert, key)
			return
		}
		errCh <- server.ListenAndServe()
	}()

	select {
	case <-ctx.Done():
		logger.Printf("shutdown requested")
	case serveErr := <-errCh:
		if !errors.Is(serveErr, http.ErrServerClosed) {
			logger.Fatalf("serve: %v", serveErr)
		}
		return
	}

	shutdownCtx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if err := server.Shutdown(shutdownCtx); err != nil {
		logger.Printf("shutdown: %v", err)
	}
}

func envOr(name, fallback string) string {
	if value, ok := os.LookupEnv(name); ok {
		return value
	}
	return fallback
}

// isLoopbackListen reports whether addr can only be reached through the local
// loopback interface. Wildcard (:8788) and empty hosts are not loopback.
func isLoopbackListen(addr string) bool {
	host, _, err := net.SplitHostPort(strings.TrimSpace(addr))
	if err != nil {
		return false
	}
	host = strings.Trim(host, "[]")
	if strings.EqualFold(host, "localhost") {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

func validateListenSecurity(listen string, authEnabled, allowAnonymous bool) error {
	if authEnabled || isLoopbackListen(listen) || allowAnonymous {
		return nil
	}
	return fmt.Errorf("refusing unauthenticated listen on %s: configure -username/-password or -users-db, bind a loopback address, or explicitly pass -allow-anonymous", listen)
}

type backendsFile struct {
	Libraries []backendConfig `json:"libraries"`
	Backends  []backendConfig `json:"backends"`
}

type backendConfig struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	Kind           string `json:"kind"`
	URL            string `json:"url"`
	Username       string `json:"username"`
	Password       string `json:"password"`
	PasswordEnv    string `json:"password_env"`
	Index          string `json:"index"`
	ReadOnly       bool   `json:"read_only"`
	TimeoutSeconds int    `json:"timeout_seconds"`

	// S3-compatible library fields (omitempty keeps old WebDAV JSON intact).
	Endpoint     string `json:"endpoint,omitempty"`
	Region       string `json:"region,omitempty"`
	Bucket       string `json:"bucket,omitempty"`
	Prefix       string `json:"prefix,omitempty"`
	AccessKey    string `json:"access_key,omitempty"`
	AccessKeyEnv string `json:"access_key_env,omitempty"`
	SecretKey    string `json:"secret_key,omitempty"`
	SecretKeyEnv string `json:"secret_key_env,omitempty"`
	PathStyle    string `json:"path_style,omitempty"`
}

func loadWebBackends(path, indexPath string, maxBody int64, logger *log.Logger) ([]httpapi.WebBackendConfig, []*indexdb.Index, error) {
	raw, err := os.ReadFile(strings.TrimSpace(path))
	if err != nil {
		return nil, nil, fmt.Errorf("read libraries config: %w", err)
	}
	var doc backendsFile
	if err := json.Unmarshal(raw, &doc); err != nil {
		return nil, nil, fmt.Errorf("parse libraries config: %w", err)
	}
	entries := doc.Libraries
	if len(entries) == 0 {
		entries = doc.Backends
	}
	if len(entries) == 0 {
		return []httpapi.WebBackendConfig{}, []*indexdb.Index{}, nil
	}
	seen := map[string]bool{}
	out := make([]httpapi.WebBackendConfig, 0, len(entries))
	indexes := make([]*indexdb.Index, 0, len(entries))
	for i, item := range entries {
		id := strings.TrimSpace(item.ID)
		if id == "" || strings.ContainsAny(id, `/\`) {
			return nil, indexes, fmt.Errorf("library %d has an invalid id", i)
		}
		if id == "local" {
			return nil, indexes, fmt.Errorf("library id %q is reserved for the local HTTP library", id)
		}
		if seen[id] {
			return nil, indexes, fmt.Errorf("duplicate library id %q", id)
		}
		seen[id] = true
		kind := strings.ToLower(strings.TrimSpace(item.Kind))
		var backend httpapi.WebBackend
		var webdavPassword string
		switch kind {
		case "", "webdav":
			kind = "webdav"
			webdavPassword = item.Password
			if envName := strings.TrimSpace(item.PasswordEnv); envName != "" {
				if value, ok := os.LookupEnv(envName); ok {
					webdavPassword = value
				} else if logger != nil {
					logger.Printf("warning: library %s password_env %s is not set", id, envName)
				}
			}
			timeout := time.Duration(item.TimeoutSeconds) * time.Second
			dav, err := webdav.New(webdav.Config{
				URL:      item.URL,
				Username: item.Username,
				Password: webdavPassword,
				Timeout:  timeout,
				MaxBody:  maxBody,
			})
			if err != nil {
				return nil, indexes, fmt.Errorf("library %s: %w", id, err)
			}
			backend = dav
		case "local":
			return nil, indexes, fmt.Errorf("library %s: local is automatic; do not configure it", id)
		case "http":
			return nil, indexes, fmt.Errorf("library %s: external HTTP libraries are not supported in this version", id)
		case "s3":
			secret := item.SecretKey
			secretEnv := strings.TrimSpace(item.SecretKeyEnv)
			if secretEnv != "" {
				if value, ok := os.LookupEnv(secretEnv); ok && value != "" {
					secret = value
				} else if logger != nil {
					logger.Printf("warning: library %s secret_key_env %s is not set or empty; falling back to secret_key", id, secretEnv)
				}
			}
			if strings.TrimSpace(secret) == "" {
				if secretEnv != "" {
					return nil, indexes, fmt.Errorf("library %s: s3 secret_key is required (secret_key_env %s is not set and secret_key is empty)", id, secretEnv)
				}
				return nil, indexes, fmt.Errorf("library %s: s3 secret_key is required", id)
			}
			accessKey := strings.TrimSpace(item.AccessKey)
			if accessEnv := strings.TrimSpace(item.AccessKeyEnv); accessEnv != "" {
				if value, ok := os.LookupEnv(accessEnv); ok && strings.TrimSpace(value) != "" {
					accessKey = strings.TrimSpace(value)
				} else if logger != nil {
					logger.Printf("warning: library %s access_key_env %s is not set or empty", id, accessEnv)
				}
			}
			timeout := time.Duration(item.TimeoutSeconds) * time.Second
			s3Backend, err := s3.New(s3.Config{
				Endpoint:  item.Endpoint,
				Region:    item.Region,
				Bucket:    item.Bucket,
				Prefix:    item.Prefix,
				AccessKey: accessKey,
				SecretKey: secret,
				PathStyle: item.PathStyle,
				Timeout:   timeout,
				MaxBody:   maxBody,
			})
			if err != nil {
				return nil, indexes, fmt.Errorf("library %s: %w", id, err)
			}
			backend = s3Backend
		default:
			return nil, indexes, fmt.Errorf("library %s: unsupported kind %q", id, kind)
		}
		name := strings.TrimSpace(item.Name)
		if name == "" {
			name = id
		}
		backendIndex := ""
		switch {
		case strings.EqualFold(strings.TrimSpace(item.Index), "off"):
		case strings.TrimSpace(item.Index) != "":
			backendIndex = strings.TrimSpace(item.Index)
		case indexPath != "":
			backendIndex = filepath.Join(filepath.Dir(indexPath), "linksave-server-"+safeIndexName(id)+".sqlite")
		}
		var index *indexdb.Index
		if backendIndex != "" {
			opened, openErr := indexdb.Open(backendIndex, backend, indexdb.Options{Logger: logger})
			if openErr != nil {
				if logger != nil {
					logger.Printf("warning: library %s index disabled: %v", id, openErr)
				}
			} else {
				index = opened
				indexes = append(indexes, index)
				if logger != nil {
					logger.Printf("library %s index: %s", id, backendIndex)
				}
			}
		}
		entry := httpapi.WebBackendConfig{
			ID:             id,
			Name:           name,
			Kind:           kind,
			Backend:        backend,
			Index:          index,
			ReadOnly:       item.ReadOnly,
			TimeoutSeconds: item.TimeoutSeconds,
			IndexConfig:    strings.TrimSpace(item.Index),
			IndexPath:      backendIndex,
			AdminOnly:      kind == "s3",
		}
		if kind == "webdav" {
			entry.URL = item.URL
			entry.Username = item.Username
			entry.Password = item.Password
			entry.PasswordEnv = strings.TrimSpace(item.PasswordEnv)
		}
		if kind == "s3" {
			entry.Endpoint = item.Endpoint
			entry.Region = item.Region
			entry.Bucket = item.Bucket
			entry.Prefix = item.Prefix
			entry.AccessKey = item.AccessKey
			entry.SecretKey = item.SecretKey
			entry.SecretKeyEnv = strings.TrimSpace(item.SecretKeyEnv)
			entry.PathStyle = item.PathStyle
		}
		out = append(out, entry)
		if logger != nil {
			if kind == "s3" {
				s3Backend := backend.(*s3.Backend)
				logger.Printf("s3 library %s (%s): %s endpoint=%s bucket=%s region=%s prefix=%s (read_only=%t)",
					id, name, s3Backend.Root(), s3Backend.Endpoint(), s3Backend.Bucket(), s3Backend.Region(), s3Backend.Prefix(), item.ReadOnly)
			} else {
				logger.Printf("webdav library %s: %s (read_only=%t)", id, backend.Root(), item.ReadOnly)
			}
		}
	}
	return out, indexes, nil
}

func safeIndexName(id string) string {
	var b strings.Builder
	for _, r := range id {
		if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
			b.WriteRune(r)
		} else {
			b.WriteByte('_')
		}
	}
	if b.Len() == 0 {
		return "backend"
	}
	return b.String()
}

func pathsOverlap(left, right string) bool {
	leftAbs, err := filepath.Abs(left)
	if err != nil {
		return true
	}
	rightAbs, err := filepath.Abs(right)
	if err != nil {
		return true
	}
	if leftAbs == rightAbs {
		return true
	}
	rel, err := filepath.Rel(leftAbs, rightAbs)
	if err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return true
	}
	rel, err = filepath.Rel(rightAbs, leftAbs)
	return err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

func defaultLibrariesPath(root, usersDB string) string {
	base := filepath.Dir(root)
	if strings.TrimSpace(usersDB) != "" {
		base = filepath.Dir(usersDB)
	}
	abs, err := filepath.Abs(base)
	if err == nil {
		base = abs
	}
	return filepath.Join(base, "linksave-server-libraries.json")
}
