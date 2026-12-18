package downloader

import (
	"context"
	"crypto/sha256"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

func digest1176(body string) string { return fmt.Sprintf("%x", sha256.Sum256([]byte(body))) }

func TestInterruptedTransferAcrossServices(t *testing.T) {
	const body = "abcdef"
	var count int
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		count++
		w.Header().Set("ETag", "\"same\"")
		if count == 1 {
			w.Header().Set("Content-Length", "6")
			fmt.Fprint(w, "abc")
			return
		}
		if r.Header.Get("Range") != "bytes=3-" || r.Header.Get("If-Range") != "\"same\"" {
			t.Error("did not resume with validator")
			w.WriteHeader(400)
			return
		}
		w.Header().Set("Content-Range", "bytes 3-5/6")
		w.WriteHeader(206)
		fmt.Fprint(w, "def")
	}))
	defer srv.Close()
	dest := filepath.Join(t.TempDir(), "file")
	req := FileRequest{Request: Request{URL: srv.URL, Purpose: "test"}, DestPath: dest, MaxFileBytes: 6, Resume: &ResumePolicy{ExpectedSHA256: digest1176(body), MaxAttempts: 1}}
	if _, err := NewService(Deps{}).DownloadFile(context.Background(), req); err == nil {
		t.Fatal("short response accepted")
	}
	if _, err := NewService(Deps{}).DownloadFile(context.Background(), req); err != nil {
		t.Fatal(err)
	}
	b, _ := os.ReadFile(dest)
	if string(b) != body {
		t.Fatal(string(b))
	}
}
