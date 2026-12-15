//go:build windows

package warpscout

import (
	"context"
	"os"
	"os/exec"
	"time"
)

func terminate(p *os.Process) error {
	if p == nil {
		return nil
	}
	return p.Kill()
}

func setMasqueCmdAttr(_ *exec.Cmd) {}

func verifyUsquePID(_ int, _, _ string) bool { return false }

func findOrphanUsquePIDs(_, _, _ string) []int { return nil }

func killOrphanPIDs(_ context.Context, _ []int, _ time.Duration) {}

func procOwnsTunIface(_ int, _ string) (owned bool, supported bool) { return false, false }

func waitTunReadyForUsque(_ context.Context, _ string, _ time.Duration) error { return nil }

func terminateMasqueProcess(p *os.Process) error {
	return terminate(p)
}

func killMasqueProcess(p *os.Process) error {
	return terminate(p)
}
