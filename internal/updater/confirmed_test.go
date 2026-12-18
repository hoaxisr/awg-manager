package updater

import (
	"context"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestE1176Mixed(t *testing.T) {
	if os.Getenv("TEST_ELF") == "" {
		t.Skip("requires local test ELF")
	}
	for _, c := range []struct {
		target, pkg, status string
		ok                  bool
	}{
		{"2.22.0+resume1176.6", "2.22.0+resume1176.6", "installed", true},
		{"2.22.0+resume1176.7", "2.22.0+resume1176.7", "installed", false},
		{"2.22.0+resume1176.6", "2.22.0+resume1176.4", "installed", false},
		{"2.22.0+resume1176.6", "2.22.0+resume1176.6", "unpacked", false},
	} {
		dir := t.TempDir()
		ipk := filepath.Join(dir, "manager.ipk")
		if e := os.WriteFile(ipk, []byte("stub"), 0600); e != nil {
			t.Fatal(e)
		}
		if e := os.WriteFile(dir+"/opkg", []byte(fmt.Sprintf(`#!/bin/sh
 if [ "$1" = status ];then echo "Package: awg-manager";echo 'Version: %s';echo 'Status: install ok %s';echo;echo "Package: awg-manager";echo "Version: 1";echo "Status: install ok installed";fi
 exit 0
 `, c.pkg, c.status)), 0755); e != nil {
			t.Fatal(e)
		}
		if e := os.WriteFile(dir+"/logger", []byte("#!/bin/sh\nexit 0\n"), 0755); e != nil {
			t.Fatal(e)
		}
		if err := os.WriteFile(dir+"/result", []byte("install "+c.target+" 91"), 0600); err != nil {
			t.Fatal(err)
		}
		cmd := exec.Command("sh", "-c", strings.Replace(buildUpgradeScript(ipk, os.Getenv("TEST_ELF")), "sleep 2;", ":;", 1))
		cmd.Env = append(os.Environ(), "PATH="+dir+":/usr/bin:/bin", "target="+c.target, "statusfile="+dir+"/status", "journal="+dir+"/result", "operation=91")
		b, e := cmd.CombinedOutput()
		_, stat := os.Stat(ipk)
		journal, _ := os.ReadFile(dir + "/result")
		t.Log(c, e, string(b), string(journal))
		if (e == nil) != c.ok || os.IsNotExist(stat) != c.ok || strings.HasPrefix(string(journal), "done ") != c.ok {
			t.Fatal(c, e, stat)
		}
	}
}
func TestE1176Selected(t *testing.T) {
	c := context.Background()
	s := New("1.0", nil, nil, t.TempDir(), nil)
	got := ""
	fn := func(_ context.Context, r downloader.FileRequest) (downloader.FileResult, error) {
		got = r.URL
		return downloader.FileResult{}, context.Canceled
	}
	s.SetDownloader(managerUpdateDownloader(t, "2.0.0", fn))
	s.CheckNow(c)
	a := s.GetCached().CandidateID
	s.SetDownloader(managerUpdateDownloader(t, "3.0.0", fn))
	s.CheckNow(c)
	if _, e := s.ApplyCandidate(c, a); a == "" || e != ErrCandidateChanged || got != "" {
		t.Fatal(a, got, e)
	}
	b := s.GetCached().CandidateID
	s.CheckNow(c)
	if accept, e := s.ApplyCandidate(c, b); e == nil || !strings.Contains(got, "_3.0.0_") || accept.Version != "3.0.0" || accept.OperationID == "" {
		t.Fatal(accept, e, got)
	}
}
func TestE1176Failure(t *testing.T) {
	dir := t.TempDir()
	s := New("3", nil, nil, dir, nil)
	old := upgradeLogPath
	defer func() { upgradeLogPath = old }()
	upgradeLogPath = dir + "/log"
	if e := os.WriteFile(upgradeLogPath, []byte("upgrade FAILED: opkg rc=255"), 0600); e != nil {
		t.Fatal(e)
	}
	s.upgradeID = 1
	s.frame.OperationID = "a"
	s.finishOperation(1, "a", os.ErrInvalid)
	if e := os.WriteFile(upgradeJournal(dir), []byte("failed 3 a"), 0600); e != nil {
		t.Fatal(e)
	}
	original := s.LastUpgradeFailure()
	if original.Reason != "upgrade FAILED: opkg rc=255" || s.LastUpgradeFailure() != original {
		t.Fatal(original)
	}
	if e := os.WriteFile(upgradeJournal(dir), []byte("done 4 b"), 0600); e != nil {
		t.Fatal(e)
	}
	s.finishOperation(1, "a", os.ErrInvalid)
	busy, _, fail, op := s.UpgradeState()
	if op != "b" {
		t.Fatal(op)
	}
	_, _, next := New("4", nil, nil, dir, nil).UpgradeSnapshot()
	if busy || fail.Reason != "" || next.Reason != "" {
		t.Fatal(busy, fail, next)
	}
}
