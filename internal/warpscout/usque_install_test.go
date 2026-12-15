package warpscout

import (
	"archive/zip"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

func buildTestZip(t *testing.T, name string, mode os.FileMode, data []byte) ([]byte, string) {
	t.Helper()
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	hdr := &zip.FileHeader{Name: name, Method: zip.Deflate}
	hdr.SetMode(mode)
	w, err := zw.CreateHeader(hdr)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := w.Write(data); err != nil {
		t.Fatal(err)
	}
	if err := zw.Close(); err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256(buf.Bytes())
	return buf.Bytes(), hex.EncodeToString(sum[:])
}

func TestUsqueInstaller_InstallAndVerify(t *testing.T) {
	payload := []byte("#!/bin/sh\necho 'usque v4.2.1'\n")
	zipBytes, wantHash := buildTestZip(t, "usque", 0o755, payload)

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write(zipBytes)
	}))
	defer srv.Close()

	dir := t.TempDir()
	dst := filepath.Join(dir, "usque")
	inst := NewUsqueInstaller(func(context.Context) []UsqueClientAttempt {
		return []UsqueClientAttempt{{Client: srv.Client()}}
	}, func() bool { return true })
	inst.candidates = []string{dst}
	inst.installPath = dst
	inst.goarch = "arm64"
	inst.specs = map[string]UsqueReleaseSpec{
		"arm64": {GOARCH: "arm64", URL: srv.URL + "/usque.zip", SHA256: wantHash, Size: int64(len(zipBytes))},
	}
	inst.versionFn = func(_ context.Context, bin string) string {
		if bin == dst {
			return "usque 4.2.1"
		}
		return ""
	}

	if info := inst.Info(); info.Available || !info.InstallAvailable || !info.SupportsTun {
		t.Fatalf("unexpected initial info: %+v", info)
	}

	info, err := inst.Install(context.Background())
	if err != nil {
		t.Fatalf("Install error: %v", err)
	}
	if !info.Available || info.Path != dst || info.Version != "usque 4.2.1" {
		t.Fatalf("unexpected installed info: %+v", info)
	}
	got, err := os.ReadFile(dst)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, payload) {
		t.Fatalf("installed binary mismatch")
	}
}

func TestUsqueInstaller_RejectsBadSHA256AndZipSlip(t *testing.T) {
	zipBytes, _ := buildTestZip(t, "usque", 0o755, []byte("hello"))
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write(zipBytes)
	}))
	defer srv.Close()

	dir := t.TempDir()
	dst := filepath.Join(dir, "usque")
	inst := NewUsqueInstaller(func(context.Context) []UsqueClientAttempt {
		return []UsqueClientAttempt{{Client: srv.Client()}}
	}, nil)
	inst.candidates = []string{dst}
	inst.installPath = dst
	inst.goarch = "mipsle"
	inst.specs = map[string]UsqueReleaseSpec{
		"mipsle": {GOARCH: "mipsle", URL: srv.URL, SHA256: "0000000000000000000000000000000000000000000000000000000000000000", Size: int64(len(zipBytes))},
	}

	if info, err := inst.Install(context.Background()); err == nil {
		t.Fatal("expected SHA256 mismatch error")
	} else if info.Installing {
		t.Fatal("expected Installing=false after failed Install")
	}
	if _, err := os.Stat(dst); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("destination should not exist after failed SHA256 check")
	}

	badZip, badHash := buildTestZip(t, "../evil/usque", 0o755, []byte("evil"))
	srv2 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write(badZip)
	}))
	defer srv2.Close()
	inst.specs["mipsle"] = UsqueReleaseSpec{GOARCH: "mipsle", URL: srv2.URL, SHA256: badHash, Size: int64(len(badZip))}
	if _, err := inst.Install(context.Background()); err == nil {
		t.Fatal("expected zip-slip path rejection")
	}
}

func TestUsqueInstaller_RejectsConcurrentInstall(t *testing.T) {
	started := make(chan struct{})
	release := make(chan struct{})
	zipBytes, wantHash := buildTestZip(t, "usque", 0o755, []byte("ok"))

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		close(started)
		<-release
		_, _ = w.Write(zipBytes)
	}))
	defer srv.Close()

	dir := t.TempDir()
	dst := filepath.Join(dir, "usque")
	inst := NewUsqueInstaller(func(context.Context) []UsqueClientAttempt {
		return []UsqueClientAttempt{{Client: srv.Client()}}
	}, nil)
	inst.candidates = []string{dst}
	inst.installPath = dst
	inst.goarch = "amd64"
	inst.specs = map[string]UsqueReleaseSpec{
		"amd64": {GOARCH: "amd64", URL: srv.URL, SHA256: wantHash, Size: int64(len(zipBytes))},
	}

	done1 := make(chan error, 1)
	go func() {
		_, err := inst.Install(context.Background())
		done1 <- err
	}()
	<-started

	if _, err := inst.Install(context.Background()); !errors.Is(err, ErrUsqueInstalling) {
		t.Fatalf("expected ErrUsqueInstalling, got %v", err)
	}
	close(release)
	if err := <-done1; err != nil {
		t.Fatalf("first install failed: %v", err)
	}
}

func TestUsqueInstaller_ClosesUnusedClientAttempts(t *testing.T) {
	zipBytes, wantHash := buildTestZip(t, "usque", 0o755, []byte("ok-binary"))
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write(zipBytes)
	}))
	defer srv.Close()

	dir := t.TempDir()
	dst := filepath.Join(dir, "usque")

	closedFirst := false
	closedSecond := false
	inst := NewUsqueInstaller(func(context.Context) []UsqueClientAttempt {
		return []UsqueClientAttempt{
			{Client: srv.Client(), Close: func() { closedFirst = true }},
			{Client: srv.Client(), Close: func() { closedSecond = true }},
		}
	}, nil)
	inst.candidates = []string{dst}
	inst.installPath = dst
	inst.goarch = "amd64"
	inst.specs = map[string]UsqueReleaseSpec{
		"amd64": {GOARCH: "amd64", URL: srv.URL, SHA256: wantHash, Size: int64(len(zipBytes))},
	}

	info, err := inst.Install(context.Background())
	if err != nil {
		t.Fatalf("Install failed: %v", err)
	}
	if info.Installing {
		t.Fatal("expected Installing=false after successful Install")
	}
	if !closedFirst || !closedSecond {
		t.Fatalf("expected all attempt Close hooks invoked, got closedFirst=%v closedSecond=%v", closedFirst, closedSecond)
	}
}
