package downloader

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"syscall"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
)

func TestRetainedPrefixOnPermanentFailure(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	seed(t, r, "abc")
	s := httptest.NewServer(http.NotFoundHandler())
	defer s.Close()
	r.URL = s.URL
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var f *httpdownload.Failure
	if !errors.As(e, &f) || f.HTTPStatus != 404 || f.Retryable || f.Retained != "partial" || f.Downloaded != 3 || f.Total != 6 {
		t.Fatal(f)
	}
}

type brokenFlush struct {
	syncErr, closeErr error
	closed            bool
}

func (b *brokenFlush) Sync() error  { return b.syncErr }
func (b *brokenFlush) Close() error { b.closed = true; return b.closeErr }
func TestFailedFlushNotAdvertised(t *testing.T) {
	fail := errors.New("writeback")
	for _, w := range []*brokenFlush{{syncErr: fail}, {closeErr: fail}} {
		r := artifactRequest(t, "abc")
		p := seed(t, r, "ab")
		retry, _, e := p.finishTransfer(w, true, context.Canceled, 0)
		if retry || !w.closed || !errors.Is(e, fail) || !p.writeFailed {
			t.Fatal(w, e)
		}
		if PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 3) != 0 || errors.Is(e, ErrPartial) {
			t.Fatal("unsafe credit")
		}
		var f *httpdownload.Failure
		if errors.As(p.failure(e, *r.Resume), &f) && f.Retained != "" {
			t.Fatal(f)
		}
	}
}

func TestRollbackAppendOnCanceledFlush(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "abcde")
	_, _, e := p.finishTransfer(&brokenFlush{syncErr: syscall.ENOSPC}, false, context.Canceled, 3)
	var f *httpdownload.Failure
	if !errors.As(p.failure(e, *r.Resume), &f) || f.Downloaded != 3 || f.Reason != "no_space" || f.Retryable || !errors.Is(e, syscall.ENOSPC) || !errors.Is(e, context.Canceled) {
		t.Fatal(f, e)
	}
	if PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 6) != 3 {
		t.Fatal("bad offset")
	}
}

func TestIdleIsNotCallerCancellation(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.Resume.IdleTimeout = 120 * time.Millisecond
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		w.Header().Set("Content-Length", "6")
		fmt.Fprint(w, "ab")
		w.(http.Flusher).Flush()
		<-q.Context().Done()
	}))
	defer s.Close()
	r.URL = s.URL
	_, e := NewService(Deps{}).DownloadFile(context.Background(), r)
	var f *httpdownload.Failure
	if !errors.As(e, &f) || errors.Is(e, context.Canceled) || !errors.Is(e, context.DeadlineExceeded) || f.Reason != "timeout" || f.Downloaded != 2 {
		t.Fatal(e, f)
	}
}
