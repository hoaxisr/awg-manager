package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http/httptest"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
)

func TestDownloadFailureEnvelope(t *testing.T) {
	for _, c := range []struct {
		retained, code string
		retry          bool
	}{
		{"partial", "DOWNLOAD_FAILED", false}, {"partial", "DOWNLOAD_PARTIAL", true}, {"ready", "DOWNLOAD_READY", true}} {
		cause := error(context.Canceled)
		if c.retry {
			cause = errors.Join(cause, downloader.ErrPartial)
		}
		f := &httpdownload.Failure{Cause: cause, Retained: c.retained, Retryable: c.retry, Downloaded: 3, Total: 6}
		for _, keep := range []string{"", "OBFUSCATOR_INSTALL_FAILED", "NO_SPACE"} {
			w := httptest.NewRecorder()
			want := keep
			if keep == "" {
				want = c.code
				if !partialDownloadError(w, f) {
					t.Fatal(c)
				}
			} else {
				writeDownloadFailure(w, 409, f, keep)
			}
			var body struct {
				Code string
				Data httpdownload.Failure
			}
			if e := json.Unmarshal(w.Body.Bytes(), &body); e != nil || body.Code != want || body.Data.Retained != c.retained || body.Data.Retryable != c.retry || body.Data.Downloaded != 3 {
				t.Fatal(e, w.Body.String())
			}
		}
	}
}

func TestFailureWithoutConfirmedBytes(t *testing.T) {
	w := httptest.NewRecorder()
	if !partialDownloadError(w, &httpdownload.Failure{Reason: "write", Cause: errors.Join(context.Canceled, downloader.ErrPartial)}) {
		t.Fatal("unhandled")
	}
	var b struct{ Code string }
	if e := json.Unmarshal(w.Body.Bytes(), &b); e != nil || b.Code != "DOWNLOAD_FAILED" {
		t.Fatal(e, w.Body.String())
	}
}
