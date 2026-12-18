package downloader

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestIPKSlotsAndClock(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	r.Purpose = "awgm-update-ipk"
	p := seed(t, r, "abc")
	old := time.Unix(1, 0)
	if e := os.Chtimes(p.path(), old, old); e != nil {
		t.Fatal(e)
	}
	if n := PartialBytes(r.DestPath, r.Purpose, r.Resume.ExpectedSHA256, 6); n != 3 {
		t.Fatal(n)
	}
	st, _ := os.Stat(p.path())
	if !st.ModTime().Equal(old) {
		t.Fatal("poll mutated file")
	}
	a, b := r.Purpose+"/awg-manager", r.Purpose+"/firc"
	if e := AdoptLegacy(r.DestPath, r.Purpose, b, digest1176("other"), 5); e != nil {
		t.Fatal(e)
	}
	if e := AdoptLegacy(r.DestPath, r.Purpose, a, r.Resume.ExpectedSHA256, 6); e != nil {
		t.Fatal(e)
	}
	p.dir = slot(r.DestPath, a)
	st, e := os.Stat(p.path())
	if e != nil || st.ModTime().Year() < 2024 {
		t.Fatal(e)
	}
	srv := httptest.NewServer(http.NotFoundHandler())
	defer srv.Close()
	r.URL = srv.URL
	r.DestPath = filepath.Join(filepath.Dir(r.DestPath), "firc.ipk")
	r.Resume = &ResumePolicy{StorageKey: b, ExpectedSHA256: digest1176("other"), ExpectedSize: 5}
	if _, err := NewService(Deps{}).DownloadFile(context.Background(), r); err == nil {
		t.Fatal("missing error")
	}
	if PartialBytes(r.DestPath, a, digest1176("abcdef"), 6) != 3 {
		t.Fatal("other package erased")
	}
	old = time.Now().Add(-7 * 24 * time.Hour)
	if e := os.Chtimes(p.path(), old, old); e != nil {
		t.Fatal(e)
	}
	if !HasStale(r.DestPath, a, digest1176("abcdef"), 6) {
		t.Fatal("expired prefix credited")
	}
	if e := DiscardStale(r.DestPath, a, digest1176("abcdef"), 6); e != nil {
		t.Fatal(e)
	}
	if _, e := os.Stat(p.path()); !os.IsNotExist(e) {
		t.Fatal("stale file retained")
	}
}

func TestLegacyAgeAndLock(t *testing.T) {
	r := artifactRequest(t, "abcdef")
	p := seed(t, r, "ab")
	old := time.Now().Add(-9 * 24 * time.Hour)
	if e := os.Chtimes(p.path(), old, old); e != nil {
		t.Fatal(e)
	}
	adopt := func() error { return AdoptLegacy(r.DestPath, r.Purpose, "new", r.Resume.ExpectedSHA256, 6) }
	unlock, e := p.lock()
	if e != nil {
		t.Fatal(e)
	}
	if adopt() == nil {
		t.Fatal("busy")
	}
	unlock()
	if e = adopt(); e != nil {
		t.Fatal(e)
	}
	if _, e = os.Stat(p.path()); !os.IsNotExist(e) {
		t.Fatal(e)
	}
	if e = os.WriteFile(r.DestPath, []byte("abcdef"), 0644); e != nil {
		t.Fatal(e)
	}
	if e = os.Chtimes(r.DestPath, old, old); e != nil {
		t.Fatal(e)
	}
	if ok, e := LegacyPackage(context.Background(), r.DestPath, r.Resume.ExpectedSHA256, 6, 6); ok || e != nil {
		t.Fatal(ok, e)
	}
}
