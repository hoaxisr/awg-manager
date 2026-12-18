package downloader

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestBoundIgnoredRanges(t *testing.T) {
	for _, attempts := range []int{3, 8} {
		r := artifactRequest(t, strings.Repeat("x", 700000))
		r.Resume.MaxAttempts = attempts
		var calls atomic.Int32
		r.Resume.wait = func(context.Context, time.Duration) error {
			if calls.Load() > 4 {
				t.Fatal("unbounded")
			}
			return nil
		}
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
			w.Header().Set("Content-Length", "700000")
			n := 10
			if calls.Add(1)%2 == 0 {
				n = 300000
			}
			io.WriteString(w, strings.Repeat("x", n))
		}))
		r.URL = srv.URL
		_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
		srv.Close()
		if !errors.Is(e, ErrPartial) || calls.Load() > 4 || calls.Load() < 3 {
			t.Fatal(calls.Load(), e)
		}
	}
}
func TestRetryBudgetRetainsStatus(t *testing.T) {
	r := artifactRequest(t, "abc")
	r.Timeout = time.Minute
	r.Resume.MaxAttempts = 8
	r.Resume.OnRetry = func(int64, int64) { t.Fatal("spurious retry") }
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
		w.Header().Set("Retry-After", "3600")
		w.WriteHeader(503)
	}))
	defer srv.Close()
	r.URL = srv.URL
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var budget *retryBudgetError
	if !errors.As(e, &budget) || !strings.Contains(e.Error(), "503") || errors.Is(e, context.DeadlineExceeded) {
		t.Fatal(e)
	}
	r.RouteOverride = &Route{Tag: "unconfigured"}
	_, e = NewService(Deps{}).DownloadFile(context.Background(), r)
	var config routeConfigurationError
	if !errors.As(e, &config) {
		t.Fatal(e)
	}
}

func TestBackoffIsNotServerAdvice(t *testing.T) {
	r := artifactRequest(t, "abc")
	r.Timeout = time.Second
	r.Resume.MaxAttempts = 8
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(503) }))
	defer srv.Close()
	r.URL = srv.URL
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var budget *retryBudgetError
	if !errors.As(e, &budget) || budget.after != 0 || budget.delay < 2*time.Second {
		t.Fatal(e)
	}
}

func TestHeaderOnlyDoesNotSpendFullBody(t *testing.T) {
	for _, recoverAt := range []int32{4, 9} {
		r := artifactRequest(t, "abcdef")
		r.Resume.MaxAttempts = 8
		r.Resume.wait = func(context.Context, time.Duration) error { return nil }
		var n atomic.Int32
		s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
			if q.Header.Get("Range") != "" {
				t.Error("unexpected Range")
			}
			w.Header().Set("Content-Length", "6")
			w.WriteHeader(200)
			if n.Add(1) >= recoverAt {
				io.WriteString(w, "abcdef")
			}
		}))
		r.URL = s.URL
		_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
		s.Close()
		if n.Load() != min(recoverAt, 8) || (e == nil) != (recoverAt == 4) {
			t.Fatal(n.Load(), e)
		}
	}
}

func TestRouteKindMismatchIsPermanent(t *testing.T) {
	r := artifactRequest(t, "abc")
	r.Resume.MaxAttempts = 8
	r.RouteOverride = &Route{Tag: "same", Kind: "singbox"}
	r.Resume.wait = func(context.Context, time.Duration) error { t.Fatal("retried conflicting kind"); return nil }
	_, e := NewService(Deps{Outbounds: &fakeOutboundsProvider{items: []Outbound{{Tag: "same", Kind: "subscription"}}}, TransportResolver: &fakeTransportResolver{}}).DownloadFile(context.Background(), r)
	var config routeConfigurationError
	if !errors.As(e, &config) {
		t.Fatal(e)
	}
}
