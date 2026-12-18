package downloader

import (
	"context"
	"crypto/tls"
	"errors"
	"fmt"
	"io"
	"math/rand/v2"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"time"
)

func networkError(err error) error {
	var u *url.Error
	if errors.As(err, &u) {
		return u.Err
	}
	return err
}

func retryNetwork(err error) bool {
	var cert *tls.CertificateVerificationError
	if errors.As(err, &cert) {
		return false
	}
	var n net.Error
	err = networkError(err)
	return errors.As(err, &n) || errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF)
}

func retryStatus(code int) bool {
	switch code {
	case 408, 429, 500, 502, 503, 504:
		return true
	}
	return false
}

func retryAfter(raw string) time.Duration {
	if seconds, err := strconv.ParseUint(raw, 10, 32); err == nil {
		return time.Duration(seconds) * time.Second
	}
	if date, err := http.ParseTime(raw); err == nil {
		return max(0, time.Until(date))
	}
	return 0
}

type routeConfigurationError struct{ error }

func (e routeConfigurationError) Unwrap() error { return e.error }

type retryBudgetError struct {
	cause error
	after time.Duration // server hint, not client backoff
	delay time.Duration
}

func (e *retryBudgetError) Unwrap() error { return e.cause }
func (e *retryBudgetError) Error() string {
	if e.delay == 0 {
		return fmt.Sprintf("%v (Retry-After %v)", e.cause, e.after)
	}
	return fmt.Sprintf("%v (retry delay %v exceeds remaining download budget)", e.cause, e.delay)
}

func retryDelay(n int, minimum time.Duration) time.Duration {
	delay := min(time.Minute, (time.Second<<min(n, 6))+rand.N(500*time.Millisecond))
	return max(delay, minimum)
}

func sleepRetry(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-timer.C:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}
