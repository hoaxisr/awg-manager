//go:build !linux

package exec

import (
	"os/exec"
	"time"
)

func setCommandProcessGroup(cmd *exec.Cmd) {
	// No-op on non-Linux hosts used for local development builds.
}

func interruptBeforeKill(*exec.Cmd, time.Duration) (finish func()) {
	return func() {} // сигналов групп нет, снимает os/exec
}

func killCommandProcessGroup(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	_ = cmd.Process.Kill()
}
