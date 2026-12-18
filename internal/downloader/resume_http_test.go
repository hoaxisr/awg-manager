package downloader

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
)

func artifactRequest(t *testing.T, body string) FileRequest {
	t.Helper()
	return FileRequest{Request: Request{URL: "http://unused.invalid", Purpose: "test", UserAgent: "test-agent"}, DestPath: filepath.Join(t.TempDir(), "candidate"), MaxFileBytes: int64(len(body)), Resume: &ResumePolicy{ExpectedSHA256: digest1176(body), ExpectedSize: int64(len(body)), MaxAttempts: 1}}
}

func seed(t *testing.T, r FileRequest, body string) partial {
	t.Helper()
	p := partial{dir: slot(r.DestPath, r.Purpose)}
	close, err := p.lock()
	if err != nil {
		t.Fatal(err)
	}
	defer close()
	if err = p.save(partialMeta{Version: 1, SHA256: r.Resume.ExpectedSHA256, Total: r.Resume.ExpectedSize, ETag: "\"v1\""}); err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(p.path(), []byte(body), 0600); err != nil {
		t.Fatal(err)
	}
	return p
}

func TestResumeRangeResponses(t *testing.T) {
	for _, c := range []struct {
		name, span, tag, reply string
		status, calls          int
	}{
		{"valid", "bytes 3-5/6", "", "def", 206, 1},
		{"ignored", "", "", "abcdef", 200, 1},
		{"wrong-start", "bytes 1-3/6", "", "bcd", 206, 2},
		{"wrong-end", "bytes 3-6/6", "", "def", 206, 2},
		{"missing", "", "", "def", 206, 2},
		{"overflow", "bytes 3-5/99999999999999999999", "", "def", 206, 2},
		{"changed-total", "bytes 3-5/9", "", "def", 206, 2},
		{"changed-tag", "bytes 3-5/6", "\"v2\"", "def", 206, 2},
		{"short-header", "bytes 3-5/6", "", "de", 206, 2},
		{"unsatisfied", "bytes */6", "", "", 416, 2},
		{"corrupt-resumed", "bytes 3-5/6", "", "xyz", 206, 2},
	} {
		t.Run(c.name, func(t *testing.T) {
			req := artifactRequest(t, "abcdef")
			p := seed(t, req, "abc")
			var calls atomic.Int32
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.Header.Get("Accept-Encoding") != "identity" || r.UserAgent() != "test-agent" {
					t.Error("wrong headers")
				}
				if calls.Add(1) == 1 {
					if r.Header.Get("Range") != "bytes=3-" {
						t.Error("wrong offset")
					}
					if c.span != "" {
						w.Header().Set("Content-Range", c.span)
					}
					if c.tag != "" {
						w.Header().Set("ETag", c.tag)
					}
					w.WriteHeader(c.status)
					fmt.Fprint(w, c.reply)
					return
				}
				if r.Header.Get("Range") != "" {
					t.Error("expected clean retry")
				}
				fmt.Fprint(w, "abcdef")
			}))
			defer srv.Close()
			req.URL = srv.URL
			res, err := NewService(Deps{}).DownloadFile(context.Background(), req)
			if err != nil || res.Size != 6 || int(calls.Load()) != c.calls {
				t.Fatalf("%v %v %d", res, err, calls.Load())
			}
			b, _ := os.ReadFile(req.DestPath)
			if string(b) != "abcdef" {
				t.Fatal(string(b))
			}
			for _, file := range []string{p.info(), p.path()} {
				if _, err := os.Stat(file); !os.IsNotExist(err) {
					t.Error("stale cache")
				}
			}
		})
	}
}

func TestResumeRejectInvalidCache(t *testing.T) {
	for _, kind := range []string{"expired", "other-hash", "invalid-json", "missing-meta", "missing-part", "oversize", "empty", "symlink"} {
		t.Run(kind, func(t *testing.T) {
			req := artifactRequest(t, "abcdef")
			p := seed(t, req, "abc")
			var err error
			switch kind {
			case "expired":
				old := time.Now().Add(-8 * 24 * time.Hour)
				err = os.Chtimes(p.path(), old, old)
			case "other-hash":
				req.Resume.ExpectedSHA256 = digest1176("new")
			case "invalid-json":
				err = os.WriteFile(p.info(), []byte("{"), 0600)
			case "missing-meta":
				err = os.Remove(p.info())
			case "missing-part":
				err = os.Remove(p.path())
			case "oversize":
				err = os.Truncate(p.path(), 7)
			case "empty":
				err = os.Truncate(p.path(), 0)
			case "symlink":
				if err = os.Remove(p.path()); err == nil {
					if err = os.Symlink(p.info(), p.path()); err != nil {
						t.Skip(err)
					}
				}
			}
			if err != nil {
				t.Fatal(err)
			}
			if n := PartialBytes(req.DestPath, req.Purpose, req.Resume.ExpectedSHA256, 6); n != 0 {
				t.Fatal(n)
			}
		})
	}
}

func TestResumeCompletedCache(t *testing.T) {
	for _, known := range []bool{false, true} {
		req := artifactRequest(t, "abcdef")
		if !known {
			req.Resume.ExpectedSize = 0
		}
		seed(t, req, "abcdef")
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if known || r.Header.Get("Range") != "bytes=6-" {
				t.Error("unexpected request")
			}
			w.Header().Set("Content-Range", "bytes */6")
			w.WriteHeader(416)
		}))
		req.URL = srv.URL
		_, err := NewService(Deps{}).DownloadFile(context.Background(), req)
		srv.Close()
		if err != nil {
			t.Fatal(err)
		}
	}
}

func TestResumeAutomaticRecovery(t *testing.T) {
	req := artifactRequest(t, "abcdef")
	req.Resume.MaxAttempts = 2
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if calls.Add(1) == 1 {
			w.Header().Set("Content-Length", "6")
			fmt.Fprint(w, "abc")
			return
		}
		if r.Header.Get("Range") != "bytes=3-" {
			t.Error("lost partial")
		}
		w.Header().Set("Content-Range", "bytes 3-5/6")
		w.WriteHeader(206)
		fmt.Fprint(w, "def")
	}))
	defer srv.Close()
	req.URL = srv.URL
	var last, retrying int64
	req.Progress = func(n, total int64) {
		if n < last || n > total || total != 6 {
			t.Errorf("%d/%d", n, total)
		}
		last = n
	}
	req.Resume.OnRetry = func(n, total int64) { retrying = n }
	_, err := NewService(Deps{}).DownloadFile(context.Background(), req)
	if err != nil || last != 6 || retrying != 3 {
		t.Fatal(err, last, retrying)
	}
}

func TestResumeIdleAndRetryCancel(t *testing.T) {
	req := artifactRequest(t, "abcdef")
	req.Resume.IdleTimeout = 250 * time.Millisecond
	req.Resume.MaxAttempts = 2
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Length", "6")
		fmt.Fprint(w, "abc")
		w.(http.Flusher).Flush()
		<-r.Context().Done()
	}))
	defer srv.Close()
	req.URL = srv.URL
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	req.Resume.OnRetry = func(n, total int64) { cancel() }
	_, err := NewService(Deps{}).DownloadFile(ctx, req)
	if !errors.Is(err, context.Canceled) || PartialBytes(req.DestPath, req.Purpose, req.Resume.ExpectedSHA256, 6) != 3 {
		t.Fatal(err)
	}
}

func TestResumeFailureNeverPublishes(t *testing.T) {
	for _, kind := range []string{"over-limit", "short", "checksum", "compression", "unauthorized", "not-found", "multipart", "unsolicited"} {
		t.Run(kind, func(t *testing.T) {
			req := artifactRequest(t, "abcdef")
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				switch kind {
				case "over-limit":
					w.(http.Flusher).Flush()
					io.WriteString(w, "abcdefg")
				case "short":
					io.WriteString(w, "abc")
				case "checksum":
					io.WriteString(w, "broken")
				case "compression":
					w.Header().Set("Content-Encoding", "gzip")
					io.WriteString(w, "abcdef")
				case "unauthorized":
					w.WriteHeader(403)
				case "not-found":
					w.WriteHeader(404)
				case "multipart":
					w.Header().Set("Content-Type", "multipart/byteranges; boundary=b")
					io.WriteString(w, "abcdef")
				case "unsolicited":
					w.WriteHeader(206)
					io.WriteString(w, "abcdef")
				}
			}))
			defer srv.Close()
			req.URL = srv.URL
			if err := os.WriteFile(req.DestPath, []byte("old"), 0600); err != nil {
				t.Fatal(err)
			}
			_, err := NewService(Deps{}).DownloadFile(context.Background(), req)
			b, _ := os.ReadFile(req.DestPath)
			if err == nil || string(b) != "old" {
				t.Fatal(err, string(b))
			}
		})
	}
}

func TestResumeRouteLockAndLimits(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "ab")
	unlock, err := p.lock()
	if err != nil {
		t.Fatal(err)
	}
	_, err = NewService(Deps{}).DownloadFile(context.Background(), r)
	unlock()
	if !errors.Is(err, errBusy) {
		t.Fatal(err)
	}
	r.RouteOverride = &Route{Tag: "missing"}
	res, err := NewService(Deps{}).DownloadFile(context.Background(), r)
	if err == nil || res.Route.Tag != "missing" || !strings.Contains(err.Error(), "missing") {
		t.Fatal(res, err)
	}
	if retryAfter("5") != 5*time.Second || retryAfter("broken") != 0 || !retryStatus(429) || !retryStatus(503) || retryStatus(404) || strongETag("W/\"weak\"") != "" {
		t.Fatal("retry policy")
	}
}

func TestResumeRouteReacquiredAfterFailure(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.URL = "http://artifact.invalid/file"
	r.Resume.MaxAttempts = 2
	var n atomic.Int32
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
		if h.URL.Host != "artifact.invalid" {
			t.Error(h.URL)
		}
		n.Add(1)
		fmt.Fprint(w, "abcdef")
	}))
	defer proxy.Close()
	port, _ := strconv.Atoi(strings.TrimPrefix(proxy.URL, "http://127.0.0.1:"))
	route := &fakeRouteProvider{route: &Route{Tag: "my-sub", Kind: "subscription"}}
	calls := 0
	svc := NewService(Deps{RouteProvider: route, Outbounds: &fakeOutboundsProvider{items: []Outbound{{Tag: "my-sub", Kind: "subscription"}}}, TransportResolver: &fakeTransportResolver{resolve: func(_ context.Context, ob Outbound) (TransportSpec, error) {
		calls++
		if calls == 1 {
			return TransportSpec{}, errors.New("temporary outage")
		}
		return TransportSpec{Mode: TransportModeProxy, ProxyPort: port}, nil
	}}})
	r.Resume.OnRetry = func(n, total int64) { route.route.Tag = "direct" }
	result, err := svc.DownloadFile(context.Background(), r)
	if err != nil || result.Route.Tag != "my-sub" || n.Load() != 1 || calls != 2 {
		t.Fatal(result, err, calls)
	}
}

func TestResumeRejectsBadRequestAndProtectsCache(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "ab")
	if err := DiscardStale(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 6); err != nil {
		t.Fatal(err)
	}
	if n := PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 6); n != 2 {
		t.Fatal(n)
	}
	unlock, err := p.lock()
	if err != nil {
		t.Fatal(err)
	}
	if err = DiscardStale(r.DestPath, r.Purpose, digest1176("new"), 6); !errors.Is(err, errBusy) {
		t.Error(err)
	}
	unlock()
	r.Resume.ExpectedSHA256 = "bad"
	if _, err := NewService(Deps{}).DownloadFile(context.Background(), r); err == nil {
		t.Fatal("invalid digest accepted")
	}
	if err = DiscardStale(r.DestPath, r.Purpose, digest1176("new"), 6); err != nil {
		t.Fatal(err)
	}
	if _, err = os.Stat(p.path()); !os.IsNotExist(err) {
		t.Fatal(err)
	}
}

func TestResumeRedirectAndChunked(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.Resume.ExpectedSize = 0
	var redirects int
	r.RedirectGuard = func(_ string) error { redirects++; return nil }
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
		if h.URL.Path != "/cdn" {
			http.Redirect(w, h, "/cdn", 307)
			return
		}
		w.(http.Flusher).Flush()
		fmt.Fprint(w, "abcdef")
	}))
	defer srv.Close()
	r.URL = srv.URL
	res, err := NewService(Deps{}).DownloadFile(context.Background(), r)
	if err != nil || res.Size != 6 || redirects != 1 {
		t.Fatal(res, err, redirects)
	}
}

func TestResumeWriteFailure(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := partial{}
	retry, err := p.transfer(strings.NewReader("abcdef"), failedDisk{}, 6, r)
	if retry || !errors.Is(err, syscall.ENOSPC) {
		t.Fatal(retry, err)
	}
}

type failedDisk struct{}

func (failedDisk) Write([]byte) (int, error) { return 0, syscall.ENOSPC }

func TestResumePartialError(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
		w.Header().Set("Content-Length", "6")
		fmt.Fprint(w, "abc")
	}))
	defer srv.Close()
	r.URL = srv.URL
	_, err := NewService(Deps{}).DownloadFile(context.Background(), r)
	if !errors.Is(err, ErrPartial) || !errors.Is(err, io.ErrUnexpectedEOF) {
		t.Fatal(err)
	}
}

func TestCappedRangesDoNotSpendFailureBudget(t *testing.T) {
	body := "abcdefghijkl"
	r := artifactRequest(t, body)
	seed(t, r, "a")
	r.Resume.OnRetry = func(int64, int64) { t.Error("unexpected retry") }
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
		var off int
		if _, e := fmt.Sscanf(h.Header.Get("Range"), "bytes=%d-", &off); e != nil || off < 1 || off >= len(body) {
			w.WriteHeader(400)
			return
		}
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", off, off, len(body)))
		w.WriteHeader(206)
		io.WriteString(w, body[off:off+1])
	}))
	defer srv.Close()
	r.URL = srv.URL
	if _, e := NewService(Deps{}).DownloadFile(context.Background(), r); e != nil {
		t.Fatal(e)
	}
}
func TestPersistLearnedTotal(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.Resume.ExpectedSize = 0
	p := seed(t, r, "abc")
	if e := os.WriteFile(p.info()+".new", []byte("interrupted"), 0600); e != nil {
		t.Fatal(e)
	}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, h *http.Request) {
		w.Header().Set("Content-Length", "3")
		w.Header().Set("Content-Range", "bytes 3-5/6")
		w.WriteHeader(206)
		io.WriteString(w, "d")
	}))
	defer srv.Close()
	r.URL = srv.URL
	if _, e := NewService(Deps{}).DownloadFile(context.Background(), r); !errors.Is(e, ErrPartial) {
		t.Fatal(e)
	}
	var restored = partial{dir: p.dir}
	if ok, e := restored.load(r.Resume.ExpectedSHA256, 0, false); !ok || e != nil || restored.meta.Total != 6 || restored.size != 4 {
		t.Fatal(restored, e)
	}
}

func TestCompleteWithoutRoute(t *testing.T) {
	for _, size := range []int64{0, 6} {
		for _, data := range []string{"abcdef", "abc", "xxxxxx"} {
			r := artifactRequest(t, "abcdef")
			r.Resume.ExpectedSize = size
			seed(t, r, data)
			unavailable := errors.New("route unavailable")
			svc := NewService(Deps{RouteProvider: &fakeRouteProvider{err: unavailable}})
			_, err := svc.DownloadFile(context.Background(), r)
			if data == "abcdef" {
				if err != nil {
					t.Fatal(err)
				}
			} else if !errors.Is(err, unavailable) {
				t.Fatal(err)
			}
		}
	}
}

func TestFullFallbackPreservesPrefix(t *testing.T) {
	for _, refuse := range []bool{false, true} {
		r := artifactRequest(t, "abcdef")
		seed(t, r, "abc")
		if refuse {
			r.Resume.BeforeFull = func() error { return syscall.ENOSPC }
		}
		s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Content-Length", "6")
			fmt.Fprint(w, "ab")
		}))
		r.URL = s.URL
		_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
		s.Close()
		if e == nil || refuse && !errors.Is(e, syscall.ENOSPC) || PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 6) != 3 {
			t.Fatal(refuse, e)
		}
	}
}
