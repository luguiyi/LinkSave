// Command linksave-server is the optional HTTP backend for LinkSave.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/luguiyi/linksave-server/internal/httpapi"
	"github.com/luguiyi/linksave-server/internal/indexdb"
	"github.com/luguiyi/linksave-server/internal/storage"
	"github.com/luguiyi/linksave-server/internal/webdav"
)

func main() {
	var (
		listen       = envOr("LINKSAVE_SERVER_LISTEN", "0.0.0.0:8788")
		root         = envOr("LINKSAVE_SERVER_ROOT", "./linksave-data")
		username     = envOr("LINKSAVE_SERVER_USERNAME", "")
		password     = envOr("LINKSAVE_SERVER_PASSWORD", "")
		maxBodyS     = envOr("LINKSAVE_SERVER_MAX_BODY", "67108864")
		cert         = envOr("LINKSAVE_SERVER_CERT", "")
		key          = envOr("LINKSAVE_SERVER_KEY", "")
		indexPath    = envOr("LINKSAVE_SERVER_INDEX", "")
		backendsPath = envOr("LINKSAVE_SERVER_BACKENDS", "")
		showVer      = false
	)
	flag.StringVar(&listen, "listen", listen, "listen address, e.g. 0.0.0.0:8788")
	flag.StringVar(&root, "root", root, "storage root directory")
	flag.StringVar(&username, "username", username, "HTTP Basic username (empty disables auth)")
	flag.StringVar(&password, "password", password, "HTTP Basic password (prefer LINKSAVE_SERVER_PASSWORD)")
	flag.StringVar(&maxBodyS, "max-body", maxBodyS, "maximum object size in bytes")
	flag.StringVar(&cert, "tls-cert", cert, "TLS certificate PEM (with -tls-key)")
	flag.StringVar(&key, "tls-key", key, "TLS private key PEM (with -tls-cert)")
	flag.StringVar(&indexPath, "index", indexPath, "SQLite index file (default: next to the executable; 'off' disables)")
	flag.StringVar(&backendsPath, "backends", backendsPath, "WebDAV backends JSON file (enables the multi-backend web console)")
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

	if strings.TrimSpace(username) == "" {
		logger.Printf("warning: -username is empty; authentication is disabled (listen=%s)", listen)
	}

	var webBackends []httpapi.WebBackendConfig
	var webIndexes []*indexdb.Index
	if strings.TrimSpace(backendsPath) != "" {
		opened, indexes, openErr := loadWebBackends(backendsPath, indexPath, maxBody, logger)
		if openErr != nil {
			logger.Fatalf("load webdav backends: %v", openErr)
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
		logger.Printf("web console backends: %d WebDAV backend(s)", len(webBackends))
	}

	handler := httpapi.New(httpapi.Config{
		Store:       store,
		Index:       index,
		Username:    strings.TrimSpace(username),
		Password:    password,
		Logger:      logger,
		WebBackends: webBackends,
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
		logger.Printf("listening on %s root=%s tls=%t auth=%t", listen, store.Root(), cert != "", username != "")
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

type backendsFile struct {
	Backends []backendConfig `json:"backends"`
}

type backendConfig struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	URL            string `json:"url"`
	Username       string `json:"username"`
	Password       string `json:"password"`
	PasswordEnv    string `json:"password_env"`
	Index          string `json:"index"`
	ReadOnly       bool   `json:"read_only"`
	TimeoutSeconds int    `json:"timeout_seconds"`
}

func loadWebBackends(path, indexPath string, maxBody int64, logger *log.Logger) ([]httpapi.WebBackendConfig, []*indexdb.Index, error) {
	raw, err := os.ReadFile(strings.TrimSpace(path))
	if err != nil {
		return nil, nil, fmt.Errorf("read backends config: %w", err)
	}
	var doc backendsFile
	if err := json.Unmarshal(raw, &doc); err != nil {
		return nil, nil, fmt.Errorf("parse backends config: %w", err)
	}
	if len(doc.Backends) == 0 {
		return nil, nil, errors.New("backends config has no backends")
	}
	seen := map[string]bool{}
	out := make([]httpapi.WebBackendConfig, 0, len(doc.Backends))
	indexes := make([]*indexdb.Index, 0, len(doc.Backends))
	for i, item := range doc.Backends {
		id := strings.TrimSpace(item.ID)
		if id == "" || strings.ContainsAny(id, `/\`) {
			return nil, indexes, fmt.Errorf("backend %d has an invalid id", i)
		}
		if seen[id] {
			return nil, indexes, fmt.Errorf("duplicate backend id %q", id)
		}
		seen[id] = true
		password := item.Password
		if envName := strings.TrimSpace(item.PasswordEnv); envName != "" {
			if value, ok := os.LookupEnv(envName); ok {
				password = value
			} else if logger != nil {
				logger.Printf("warning: backend %s password_env %s is not set", id, envName)
			}
		}
		timeout := time.Duration(item.TimeoutSeconds) * time.Second
		backend, err := webdav.New(webdav.Config{
			URL:      item.URL,
			Username: item.Username,
			Password: password,
			Timeout:  timeout,
			MaxBody:  maxBody,
		})
		if err != nil {
			return nil, indexes, fmt.Errorf("backend %s: %w", id, err)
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
					logger.Printf("warning: backend %s index disabled: %v", id, openErr)
				}
			} else {
				index = opened
				indexes = append(indexes, index)
				if logger != nil {
					logger.Printf("backend %s index: %s", id, backendIndex)
				}
			}
		}
		out = append(out, httpapi.WebBackendConfig{
			ID:       id,
			Name:     name,
			Kind:     "webdav",
			Backend:  backend,
			Index:    index,
			ReadOnly: item.ReadOnly,
		})
		if logger != nil {
			logger.Printf("webdav backend %s: %s (read_only=%t)", id, backend.Root(), item.ReadOnly)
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
