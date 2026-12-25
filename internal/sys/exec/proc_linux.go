//go:build linux

package exec

import (
	"os/exec"
	"syscall"
	"time"
)

func setCommandProcessGroup(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	// On deadline, kill the whole process group, not just the direct child:
	// init-script style commands (e.g. "S99zapret restart") spawn daemons that
	// inherit our stdout/stderr pipes, and Go's default Cancel (Process.Kill)
	// leaves them alive holding the pipe — cmd.Run() then blocks forever and
	// the timeout never fires.
	cmd.Cancel = func() error {
		if cmd.Process == nil {
			return nil
		}
		return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
	}
}

// interruptBeforeKill меняет снятие команды: сначала SIGINT группе, SIGKILL —
// через grace. Возвращённую функцию зовут после конца команды: она снимает
// то, что осталось от прерванной группы.
func interruptBeforeKill(cmd *exec.Cmd, grace time.Duration) (finish func()) {
	interrupted := false
	cmd.Cancel = func() error {
		interrupted = true
		// WaitDelay после Cancel — срок до снятия процесса, а без Cancel — срок
		// ожидания труб у службы, запущенной командой; растёт только первый.
		// Гонки нет: os/exec читает поле после Cancel, а Wait дожидается его.
		cmd.WaitDelay = grace
		return syscall.Kill(-cmd.Process.Pid, syscall.SIGINT)
	}
	return func() {
		if interrupted {
			killCommandProcessGroup(cmd)
		}
	}
}

func killCommandProcessGroup(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
}
