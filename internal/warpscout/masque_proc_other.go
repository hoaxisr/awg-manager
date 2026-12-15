//go:build !linux && !windows

package warpscout

import (
	"context"
	"os/exec"
	"syscall"
	"time"
)

func setMasqueCmdAttr(cmd *exec.Cmd) {
	if cmd == nil {
		return
	}
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
}

func verifyUsquePID(_ int, _, _ string) bool { return false }

func findOrphanUsquePIDs(_, _, _ string) []int { return nil }

func killOrphanPIDs(_ context.Context, _ []int, _ time.Duration) {}

func procOwnsTunIface(_ int, _ string) (owned bool, supported bool) { return false, false }

func waitTunReadyForUsque(_ context.Context, _ string, _ time.Duration) error { return nil }
