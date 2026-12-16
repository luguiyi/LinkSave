package s3

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/luguiyi/linksave-server/internal/storage"
)

type cancelReadCloser struct {
	io.ReadCloser
	cancel context.CancelFunc
	once   sync.Once
}

func (c *cancelReadCloser) Close() error {
	err := c.ReadCloser.Close()
	c.once.Do(c.cancel)
	return err
}

// do signs and sends one S3 request, retrying transient failures with a
// bounded exponential backoff (or Retry-After) and a per-attempt timeout
// derived from the backend configuration. The returned response may have a
// non-2xx status; callers must close its Body on every path.
func (b *Backend) do(ctx context.Context, method, key string, bucketLevel bool, query url.Values, body []byte, headers map[string]string) (*http.Response, *storage.Error) {
	if ctx == nil {
		ctx = context.Background()
	}
	attempts := b.maxAttempts
	if attempts < 1 {
		attempts = 1
	}
	payloadHash := sha256Hex(body)
	for attempt := 0; attempt < attempts; attempt++ {
		if err := ctx.Err(); err != nil {
			return nil, b.contextError(err)
		}
		attemptCtx := ctx
		cancel := context.CancelFunc(func() {})
		if b.timeout > 0 {
			attemptCtx, cancel = context.WithTimeout(ctx, b.timeout)
		}
		u, _ := b.newObjectURL(key, bucketLevel)
		if len(query) > 0 {
			u.RawQuery = canonicalQueryString(query)
		}
		var reader io.Reader
		if body != nil {
			reader = bytes.NewReader(body)
		}
		req, err := http.NewRequestWithContext(attemptCtx, method, u.String(), reader)
		if err != nil {
			cancel()
			return nil, errIO("build s3 request: " + b.sanitizeMessage(err.Error()))
		}
		for name, value := range headers {
			req.Header.Set(name, value)
		}
		if body != nil && req.ContentLength != int64(len(body)) {
			req.ContentLength = int64(len(body))
		}
		now := b.now()
		if now.IsZero() {
			now = time.Now()
		}
		signRequest(req, payloadHash, b.accessKey, b.secretKey, b.sessionToken, b.region, now)

		resp, err := b.client.Do(req)
		if err != nil {
			cancel()
			if ctx.Err() != nil {
				return nil, b.contextError(ctx.Err())
			}
			if attempt < attempts-1 {
				wait := b.backoff(attempt)
				if !sleepContext(ctx, wait) {
					return nil, b.contextError(ctx.Err())
				}
				continue
			}
			return nil, b.transportError(err)
		}
		if retryableStatus(resp.StatusCode) && attempt < attempts-1 {
			wait := b.retryWait(resp.Header.Get("Retry-After"), attempt)
			_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 64<<10))
			resp.Body.Close()
			cancel()
			if !sleepContext(ctx, wait) {
				return nil, b.contextError(ctx.Err())
			}
			continue
		}
		resp.Body = &cancelReadCloser{ReadCloser: resp.Body, cancel: cancel}
		return resp, nil
	}
	return nil, b.contextError(ctx.Err())
}

func retryableStatus(status int) bool {
	switch status {
	case http.StatusRequestTimeout, http.StatusTooManyRequests,
		http.StatusInternalServerError, http.StatusBadGateway,
		http.StatusServiceUnavailable, http.StatusGatewayTimeout:
		return true
	}
	return false
}

func (b *Backend) backoff(attempt int) time.Duration {
	base := b.retryBase
	if base <= 0 {
		base = 100 * time.Millisecond
	}
	wait := base << uint(attempt)
	if b.maxRetryWait > 0 && wait > b.maxRetryWait {
		wait = b.maxRetryWait
	}
	return wait
}

func (b *Backend) retryWait(retryAfter string, attempt int) time.Duration {
	header := strings.TrimSpace(retryAfter)
	if header == "" {
		return b.backoff(attempt)
	}
	var wait time.Duration
	if seconds, err := strconv.Atoi(header); err == nil {
		if seconds < 0 {
			return b.backoff(attempt)
		}
		wait = time.Duration(seconds) * time.Second
	} else if when, err := http.ParseTime(header); err == nil {
		wait = time.Until(when)
		if wait < 0 {
			wait = 0
		}
	} else {
		return b.backoff(attempt)
	}
	if b.maxRetryWait > 0 && wait > b.maxRetryWait {
		wait = b.maxRetryWait
	}
	return wait
}

func sleepContext(ctx context.Context, duration time.Duration) bool {
	if duration <= 0 {
		return ctx.Err() == nil
	}
	timer := time.NewTimer(duration)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return false
	case <-timer.C:
		return true
	}
}

func (b *Backend) contextError(err error) *storage.Error {
	switch {
	case errors.Is(err, context.DeadlineExceeded):
		return errIO("s3 request timed out")
	case errors.Is(err, context.Canceled):
		return errIO("s3 request canceled")
	default:
		return errIO("s3 request canceled")
	}
}

func (b *Backend) transportError(err error) *storage.Error {
	if err == nil {
		return errIO("s3 request failed")
	}
	var netErr net.Error
	if errors.Is(err, context.DeadlineExceeded) || (errors.As(err, &netErr) && netErr.Timeout()) {
		return errIO("s3 request timed out after " + b.timeout.String())
	}
	if errors.Is(err, context.Canceled) {
		return errIO("s3 request canceled")
	}
	return errIO("s3 request failed: " + b.sanitizeMessage(err.Error()))
}
