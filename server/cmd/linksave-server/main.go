// Command linksave-server is the optional HTTP backend for LinkSave.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/luguiyi/linksave-server/internal/httpapi"
	"github.com/luguiyi/linksave-server/internal/storage"
)

func main() {
	var (
		listen   = envOr("LINKSAVE_SERVER_LISTEN", "127.0.0.1:8788")
		root     = envOr("LINKSAVE_SERVER_ROOT", "./linksave-data")
		username = envOr("LINKSAVE_SERVER_USERNAME", "")
		password = envOr("LINKSAVE_SERVER_PASSWORD", "")
		maxBodyS = envOr("LINKSAVE_SERVER_MAX_BODY", "67108864")
		cert     = envOr("LINKSAVE_SERVER_CERT", "")
		key      = envOr("LINKSAVE_SERVER_KEY", "")
		showVer  = false
	)
	flag.StringVar(&listen, "listen", listen, "listen address, e.g. 127.0.0.1:8788")
	flag.StringVar(&root, "root", root, "storage root directory")
	flag.StringVar(&username, "username", username, "HTTP Basic username (empty disables auth)")
	flag.StringVar(&password, "password", password, "HTTP Basic password (prefer LINKSAVE_SERVER_PASSWORD)")
	flag.StringVar(&maxBodyS, "max-body", maxBodyS, "maximum object size in bytes")
	flag.StringVar(&cert, "tls-cert", cert, "TLS certificate PEM (with -tls-key)")
	flag.StringVar(&key, "tls-key", key, "TLS private key PEM (with -tls-cert)")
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
	handler := httpapi.New(httpapi.Config{
		Store:    store,
		Username: strings.TrimSpace(username),
		Password: password,
		Logger:   logger,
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
