package updater

import (
	"context"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"os"
	"testing"
)

func TestDDisable(t *testing.T) {
	su := &fakeSingboxUpdater{installed: true, updateAvailable: true}
	s := New("1", newAutoInstallTestSettings(t, true), nil, t.TempDir(), su)
	s.SetDownloader(&fakeDownloader{readAllFn: func(context.Context, downloader.Request) ([]byte, downloader.ResponseMeta, error) {
		if e := s.settings.Update(func(v *storage.Settings) error { v.Updates.AutoInstallEnabled = false; return nil }); e != nil {
			t.Fatal(e)
		}
		return nil, downloader.ResponseMeta{}, os.ErrInvalid
	}})
	s.runAutoInstallActions(context.Background())
	on, _, _ := s.autoInstallSettings()
	if on || su.updateCalls != 0 || s.readAutoInstallMarker() != nil {
		t.Fatal(on, su.updateCalls, s.readAutoInstallMarker())
	}
}

type policyProbe struct {
	fakeSingboxUpdater
	disable      func()
	duringStatus bool
}

func (p *policyProbe) UpdateStatus(context.Context) (bool, bool, string, string) {
	if p.duringStatus {
		p.disable()
	}
	return true, true, "1", "2"
}
func (p *policyProbe) UpdateIf(_ context.Context, allowed func() error) error {
	if p.duringStatus {
		panic("policy not rechecked after status")
	}
	p.disable()
	if err := allowed(); err != nil {
		return err
	}
	p.updateCalls++
	return nil
}
func TestAutomaticEntryPoints(t *testing.T) {
	for _, startup := range []bool{false, true} {
		for _, status := range []bool{false, true} {
			p := &policyProbe{duringStatus: status}
			s := New("1", newAutoInstallTestSettings(t, true), nil, t.TempDir(), p)
			s.SetDownloader(failingDownloader())
			disabled := false
			p.disable = func() {
				disabled = true
				if e := s.settings.Update(func(v *storage.Settings) error { v.Updates.AutoInstallEnabled = false; return nil }); e != nil {
					t.Fatal(e)
				}
			}
			if startup {
				s.autoInstallStartupCatchUp(context.Background())
			} else {
				s.runAutoInstallActions(context.Background())
			}
			if !disabled || p.updateCalls != 0 || s.readAutoInstallMarker() != nil {
				t.Fatal(startup, status, disabled, p.updateCalls)
			}
		}
	}
}
