//go:build linux

package exec

import (
	"os/exec"
	"syscall"
	"time"

	"golang.org/x/sys/unix"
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

// interruptBeforeKill меняет снятие команды: сначала SIGINT группе, и только
// когда сама команда вышла или кончился grace — SIGKILL тому, что осталось.
//
// Ждём внутри Cancel, а не через WaitDelay: он один на срок до SIGKILL и на
// ожидание труб, и потомок, держащий вывод, задержал бы Run на весь grace, хотя
// команда уже вышла.
func interruptBeforeKill(cmd *exec.Cmd, grace time.Duration) {
	cmd.Cancel = func() error {
		pid := cmd.Process.Pid
		if err := syscall.Kill(-pid, syscall.SIGINT); err != nil {
			return err
		}
		exited := make(chan struct{})
		go func() {
			defer close(exited)
			// WNOWAIT: код выхода забирает cmd.Wait; забрал раньше — ECHILD.
			for unix.Waitid(unix.P_PID, pid, nil, unix.WEXITED|unix.WNOWAIT, nil) == unix.EINTR {
			}
		}()
		select {
		case <-exited:
		case <-time.After(grace):
		}
		killCommandProcessGroup(cmd)
		return nil
	}
}

func killCommandProcessGroup(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
}
