package downloader

import (
	"context"
	"errors"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"sync/atomic"
	"testing"
	"time"
)

func TestAuditDownload(t *testing.T) {
	for _, mode := range []string{"index-change", "unknown-length", "unexpected-200", "late-failure", "long-range", "known-part"} {
		t.Run(mode, func(t *testing.T) {
			r := artifactRequest(t, "abcdef")
			if mode == "unknown-length" {
				r.Resume.ExpectedSize = 0
			}
			p := seed(t, r, "abc")
			if mode == "known-part" {
				p = seed(t, r, "abcdef")
			}
			if mode == "index-change" || mode == "known-part" {
				r.Resume.ExpectedSize = 7
				r.MaxFileBytes = 7
			}
			var calls atomic.Int32
			appended := make(chan struct{}, 1)
			if mode == "late-failure" {
				r.Progress = func(n, total int64) {
					if n == 6 {
						select {
						case appended <- struct{}{}:
						default:
						}
					}
				}
			}
			r.Resume.MaxAttempts = 4
			r.Resume.wait = func(context.Context, time.Duration) error { return nil }
			s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
				i := calls.Add(1)
				t.Log("GET", i, q.Header.Get("Range"))
				if i > 1 {
					w.WriteHeader(503)
					return
				}
				switch mode {
				case "unexpected-200":
					w.Header().Set("Content-Length", "6")
					io.WriteString(w, "X")
				case "unknown-length":
					io.WriteString(w, "ab")
				case "late-failure":
					w.Header().Set("Content-Range", "bytes 3-5/6")
					w.WriteHeader(206)
					w.(http.Flusher).Flush()
					io.WriteString(w, "def")
					w.(http.Flusher).Flush()
					select {
					case <-appended:
					case <-q.Context().Done():
						return
					case <-time.After(15 * time.Second):
						t.Error("prefix was not appended")
						return
					}
					io.WriteString(w, "g")
				case "long-range":
					w.Header().Set("Content-Range", "bytes 3-3/6")
					w.WriteHeader(206)
					w.(http.Flusher).Flush()
					io.WriteString(w, "de")
				default:
					w.WriteHeader(404)
				}
			}))
			defer s.Close()
			r.URL = s.URL
			res, e := NewService(Deps{}).DownloadFile(context.Background(), r)
			b, _ := os.ReadFile(p.path())
			want := "abc"
			if mode == "known-part" {
				want = "abcdef"
			}
			if string(b) != want || e == nil {
				t.Fatalf("retained %q err %v", b, e)
			}
			if (mode == "known-part" || mode == "index-change") && calls.Load() != 0 {
				t.Fatal("unexpected GET")
			}
			var f *httpdownload.Failure
			t.Logf("first err=%v partial=%q size=%d", e, b, res.Size)
			if errors.As(e, &f) {
				t.Logf("retained=%s size=%d retryable=%t reason=%s", f.Retained, f.Downloaded, f.Retryable, f.Reason)
			}
		})
	}
}

func TestAuditKind(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.RouteOverride = &Route{Tag: "late"}
	r.Resume.MaxAttempts = 4
	ob := &fakeOutboundsProvider{}
	var route string
	r.Resume.wait = func(context.Context, time.Duration) error {
		kind := "singbox"
		if route != "" {
			kind = "subscription"
		}
		ob.items = []Outbound{{Tag: "late", Kind: kind}}
		return nil
	}
	svc := NewService(Deps{Outbounds: ob, TransportResolver: &fakeTransportResolver{resolve: func(ctx context.Context, o Outbound) (TransportSpec, error) {
		route += o.Kind + " "
		return TransportSpec{}, errors.New("temporarily unavailable")
	}}})
	_, err := svc.DownloadFile(context.Background(), r)
	if route != "singbox " || err == nil {
		t.Fatal(route, err)
	}
}
