package updater

import (
	"github.com/hoaxisr/awg-manager/internal/backup"

	"os"
	"testing"
)

func TestDJournal(t *testing.T) {
	dir := t.TempDir()
	s := New("3", nil, nil, dir, nil)
	if e := os.WriteFile(upgradeJournal(dir), []byte("done 2 123"), 0600); e != nil {
		t.Fatal(e)
	}
	if s.IsUpgrading() || s.LastUpgradeFailure().Reason != "" {
		t.Fatal(s.LastUpgradeFailure())
	}
	s = New("2", nil, nil, dir, nil)
	g, e := backup.LockOperation(dir)
	if e != nil {
		t.Fatal(e)
	}
	if s.IsUpgrading() {
		t.Fatal("restore treated as upgrade")
	}
	if e = os.WriteFile(upgradeJournal(dir), []byte("install 4 321"), 0600); e != nil {
		t.Fatal(e)
	}
	if !s.IsUpgrading() {
		t.Fatal("missing installer")
	}
	g.Close()
	if s.IsUpgrading() || s.LastUpgradeFailure().Reason == "" {
		t.Fatal("lost incomplete operation")
	}
	next := New("2", nil, nil, dir, nil)
	next.IsUpgrading()
	if !s.LastUpgradeFailure().At.Equal(next.LastUpgradeFailure().At) {
		t.Fatal("moving failure time")
	}
	if err := os.WriteFile(upgradeJournal(dir), []byte("done 5 432"), 0600); err != nil {
		t.Fatal(err)
	}
	if busy, _, fail := s.UpgradeSnapshot(); busy || fail.Reason != "" {
		t.Fatal("stale failure", fail)
	}
}
