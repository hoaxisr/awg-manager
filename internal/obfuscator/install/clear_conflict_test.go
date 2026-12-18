package install

import (
	"os"
	"testing"
)

func TestAuditPhobos(t *testing.T) {
	s := newTestService(t, Deps{Downloader: &reviewCleaner{}, InstanceCount: func(string) (int, error) { return 0, nil }}, "x")
	const key = "obf-phobos"
	bin := s.subs[key].bin
	if e := os.WriteFile(bin+".tmp", []byte("partial"), 0600); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(bin, []byte("incomplete"), 0644); e != nil {
		t.Fatal(e)
	}
	if e := os.Chmod(bin, 0644); e != nil {
		t.Fatal(e)
	}
	st, e := s.Status(key)
	if e != nil {
		t.Fatal(e)
	}
	if st.BinariesPresent || !st.HasDownload || !st.ClearBlocked || s.ClearDownload(key) == nil {
		t.Fatal(st)
	}
	if b, e := os.ReadFile(bin); e != nil || string(b) != "incomplete" {
		t.Fatal(e)
	}
}
