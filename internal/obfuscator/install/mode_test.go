package install

import (
	"context"
	"os"
	"testing"
)

func TestDMode(t *testing.T) {
	s := newTestService(t, Deps{Downloader: &reviewCleaner{}, InstanceCount: func(string) (int, error) { return 0, nil }}, "x")
	const key = "obf-phobos"
	bin := s.subs[key].bin
	if e := os.WriteFile(bin, []byte("x"), 0644); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(bin+".tmp", []byte("x"), 0600); e != nil {
		t.Fatal(e)
	}
	st, _ := s.Status(key)
	p, e := s.EnsureInstalled(context.Background(), key)
	if st.InstalledVersion != "" || !st.UpdateAvailable || p != bin || e != nil || !binaryPresent(p) || s.ClearDownload(key) == nil {
		t.Fatal(st, p, e)
	}
	if e = os.Chmod(bin, 0644); e != nil {
		t.Fatal(e)
	}
	if s.subs[key].binaryMatchesSpec() {
		t.Fatal("cached non-executable")
	}
}
