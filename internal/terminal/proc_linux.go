//go:build linux

package terminal

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strconv"
	"syscall"
)

func setTerminalSysProcAttr(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{
		Setpgid: true,
		// PR_SET_PDEATHSIG: kernel sends SIGTERM to ttyd when our process
		// dies (including SIGKILL/crash). Without this the child outlives
		// us and keeps holding its TCP port — over multiple awg-manager
		// restarts the [7681..N] range fills with orphaned ttyd zombies.
		// Сигнал приходит по смерти потока, создавшего ttyd, — см. runTtyd.
		Pdeathsig: syscall.SIGTERM,
	}
}

func terminateProcess(proc *os.Process) error {
	return proc.Signal(syscall.SIGTERM)
}

// procDir — переменная, тесты подменяют путь.
var procDir = "/proc"

// ownTtydRe — cmdline (через пробел) ttyd, который запускали мы: нынешний вид
// (ttydArgs) и прежние — с --once, а до него и без -d.
var ownTtydRe = regexp.MustCompile(`^(?:\S*/)?ttyd --writable(?: -d 3)? --port (\d+) --interface lo(?: --once)? (?:\S*/)?login$`)

// orphanTtyd ищет наши ttyd, оставшиеся без демона: родитель — init. ttyd
// живого демона и запущенный пользователем сюда не попадают.
func orphanTtyd() []int {
	entries, err := os.ReadDir(procDir)
	if err != nil {
		return nil
	}
	var pids []int
	for _, e := range entries {
		pid, err := strconv.Atoi(e.Name())
		if err != nil {
			continue
		}
		raw, err := os.ReadFile(filepath.Join(procDir, e.Name(), "cmdline"))
		if err != nil {
			continue
		}
		// /proc cmdline uses NUL separators between argv items.
		match := ownTtydRe.FindSubmatch(bytes.ReplaceAll(bytes.TrimRight(raw, "\x00"), []byte{0}, []byte{' '}))
		if match == nil {
			continue
		}
		// Прежние версии занимали первый свободный из 7681..7690.
		if port, _ := strconv.Atoi(string(match[1])); port != ttydPort && (port < 7681 || port > 7690) {
			continue
		}
		status, err := os.ReadFile(filepath.Join(procDir, e.Name(), "status"))
		if err != nil || !bytes.Contains(status, []byte("\nPPid:\t1\n")) {
			continue
		}
		pids = append(pids, pid)
	}
	return pids
}

// killOrphanTtyd kills orphans left by SIGKILL'd / crashed previous
// awg-manager instances — Pdeathsig only protects against future deaths,
// not past ones. SIGKILL: an orphan may still be holding a session, SIGTERM
// with grace period would prolong startup unnecessarily.
func killOrphanTtyd() []int {
	var killed []int
	for _, pid := range orphanTtyd() {
		if err := syscall.Kill(pid, syscall.SIGKILL); err == nil {
			killed = append(killed, pid)
		}
	}
	return killed
}
