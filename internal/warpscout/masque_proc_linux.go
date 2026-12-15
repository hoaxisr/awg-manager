//go:build linux

package warpscout

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"
)

func setMasqueCmdAttr(cmd *exec.Cmd) {
	if cmd == nil {
		return
	}
	// Setpgid — для чистого снятия группы процессов при Stop;
	// Pdeathsig: SIGTERM — ядро гасит usque при аварийной гибели демона (kill -9 / OOM),
	// чтобы осиротевший процесс не держал opkgtunN после перезапуска awg-manager.
	cmd.SysProcAttr = &syscall.SysProcAttr{
		Setpgid:   true,
		Pdeathsig: syscall.SIGTERM,
	}
}

func parseProcCmdline(raw []byte) []string {
	trimmed := bytes.TrimRight(raw, "\x00")
	if len(trimmed) == 0 {
		return nil
	}
	parts := bytes.Split(trimmed, []byte{0})
	out := make([]string, 0, len(parts))
	for _, p := range parts {
		out = append(out, string(p))
	}
	return out
}

func usqueCmdlineMatches(args []string, iface, cfgPath, runtimeDir string) bool {
	if len(args) < 2 || filepath.Base(args[0]) != "usque" {
		return false
	}
	if iface == "" && cfgPath == "" && runtimeDir == "" {
		return false
	}
	hasNativetun := false
	for _, a := range args[1:] {
		if a == "nativetun" {
			hasNativetun = true
			break
		}
	}
	if !hasNativetun {
		return false
	}

	cleanCfg := ""
	if cfgPath != "" {
		cleanCfg = filepath.Clean(cfgPath)
	}
	cleanDirPrefix := ""
	if runtimeDir != "" {
		cleanDirPrefix = filepath.Clean(runtimeDir) + string(os.PathSeparator)
	}

	matchedIface := false
	matchedCfg := false
	matchedDir := false
	for i := 1; i < len(args); i++ {
		a := args[i]
		if iface != "" {
			if a == "--interface-name" && i+1 < len(args) && args[i+1] == iface {
				matchedIface = true
			} else if strings.HasPrefix(a, "--interface-name=") && strings.TrimPrefix(a, "--interface-name=") == iface {
				matchedIface = true
			}
		}
		var cfgArg string
		switch {
		case (a == "-c" || a == "--config") && i+1 < len(args):
			cfgArg = args[i+1]
		case strings.HasPrefix(a, "-c="):
			cfgArg = strings.TrimPrefix(a, "-c=")
		case strings.HasPrefix(a, "--config="):
			cfgArg = strings.TrimPrefix(a, "--config=")
		}
		if cfgArg != "" {
			cleanArg := filepath.Clean(cfgArg)
			if cleanCfg != "" && cleanArg == cleanCfg {
				matchedCfg = true
			}
			if cleanDirPrefix != "" && strings.HasPrefix(cleanArg, cleanDirPrefix) {
				matchedDir = true
			}
		}
	}
	// Все заданные критерии обязаны совпасть (AND), чтобы не затронуть сторонний
	// вручную запущенный usque с тем же --interface-name, но чужим -c конфигом.
	return (iface == "" || matchedIface) && (cfgPath == "" || matchedCfg) && (runtimeDir == "" || matchedDir)
}

func readProcCmdline(pid int) ([]string, bool) {
	raw, err := os.ReadFile(filepath.Join("/proc", strconv.Itoa(pid), "cmdline"))
	if err != nil {
		return nil, false
	}
	args := parseProcCmdline(raw)
	return args, len(args) > 0
}

func verifyUsquePID(pid int, iface, cfgPath string) bool {
	if pid <= 1 || pid == os.Getpid() {
		return false
	}
	args, ok := readProcCmdline(pid)
	if !ok {
		return false
	}
	return usqueCmdlineMatches(args, iface, cfgPath, "")
}

func findOrphanUsquePIDs(iface, cfgPath, runtimeDir string) []int {
	entries, err := os.ReadDir("/proc")
	if err != nil {
		return nil
	}
	self := os.Getpid()
	var pids []int
	for _, e := range entries {
		if !e.IsDir() {
			continue
		}
		pid, err := strconv.Atoi(e.Name())
		if err != nil || pid <= 1 || pid == self {
			continue
		}
		args, ok := readProcCmdline(pid)
		if !ok {
			continue
		}
		if usqueCmdlineMatches(args, iface, cfgPath, runtimeDir) {
			pids = append(pids, pid)
		}
	}
	return pids
}

func procAliveNonZombie(pid int) bool {
	if pid <= 1 {
		return false
	}
	if err := syscall.Kill(pid, 0); err != nil && err != syscall.EPERM {
		return false
	}
	statBytes, err := os.ReadFile(filepath.Join("/proc", strconv.Itoa(pid), "stat"))
	if err != nil {
		return false
	}
	// Поле состояния идёт сразу после последнего ')' имени процесса.
	s := string(statBytes)
	if idx := strings.LastIndexByte(s, ')'); idx >= 0 && idx+2 < len(s) {
		state := strings.TrimSpace(s[idx+1:])
		if strings.HasPrefix(state, "Z") || strings.HasPrefix(state, "X") {
			return false
		}
	}
	return true
}

func signalOrphanPID(pid int, sig syscall.Signal) {
	if pgid, err := syscall.Getpgid(pid); err == nil && pgid == pid {
		if err := syscall.Kill(-pid, sig); err == nil {
			return
		}
	}
	_ = syscall.Kill(pid, sig)
}

func killOrphanPIDs(ctx context.Context, pids []int, grace time.Duration) {
	if len(pids) == 0 {
		return
	}
	self := os.Getpid()
	seen := make(map[int]bool, len(pids))
	var alive []int
	for _, pid := range pids {
		if pid <= 1 || pid == self || seen[pid] {
			continue
		}
		seen[pid] = true
		if procAliveNonZombie(pid) {
			signalOrphanPID(pid, syscall.SIGTERM)
			alive = append(alive, pid)
		}
	}
	if len(alive) == 0 {
		return
	}

	waitGone := func(limit time.Duration) []int {
		deadline := time.NewTimer(limit)
		defer deadline.Stop()
		tick := time.NewTicker(50 * time.Millisecond)
		defer tick.Stop()
		for {
			next := alive[:0]
			for _, pid := range alive {
				if procAliveNonZombie(pid) {
					next = append(next, pid)
				}
			}
			alive = next
			if len(alive) == 0 {
				return nil
			}
			select {
			case <-ctx.Done():
				return alive
			case <-deadline.C:
				return alive
			case <-tick.C:
			}
		}
	}

	alive = waitGone(grace)
	if len(alive) == 0 {
		return
	}
	for _, pid := range alive {
		signalOrphanPID(pid, syscall.SIGKILL)
	}
	_ = waitGone(time.Second)
}

// procOwnsTunIface проверяет через /proc/<pid>/fd и /proc/<pid>/fdinfo,
// что именно этот процесс держит /dev/net/tun с привязанным интерфейсом iface
// (строка `iff:\t<iface>` в fdinfo появляется только после успешного TUNSETIFF).
// supported == false означает, что /proc/<pid>/fd недоступен для чтения.
func procOwnsTunIface(pid int, iface string) (owned bool, supported bool) {
	return procOwnsTunIfaceAt("/proc", pid, iface)
}

func procOwnsTunIfaceAt(procRoot string, pid int, iface string) (owned bool, supported bool) {
	if pid <= 0 || iface == "" {
		return false, false
	}
	fdDir := filepath.Join(procRoot, strconv.Itoa(pid), "fd")
	entries, err := os.ReadDir(fdDir)
	if err != nil {
		// Если procRoot существует, а /proc/<pid>/fd исчез (ENOENT/ESRCH),
		// procfs доступен, но процесс уже вышел/reaped — не возвращаем supported=false,
		// чтобы waitSysNetIface не принял умерший usque за готовый на persistent tun.
		if errors.Is(err, os.ErrNotExist) || errors.Is(err, syscall.ESRCH) {
			if _, serr := os.Stat(procRoot); serr == nil {
				return false, true
			}
		}
		return false, false
	}
	for _, e := range entries {
		target, err := os.Readlink(filepath.Join(fdDir, e.Name()))
		if err != nil || target != "/dev/net/tun" {
			continue
		}
		info, err := os.ReadFile(filepath.Join(procRoot, strconv.Itoa(pid), "fdinfo", e.Name()))
		if err != nil {
			continue
		}
		if fdinfoHasIff(string(info), iface) {
			return true, true
		}
	}
	return false, true
}

func fdinfoHasIff(info, iface string) bool {
	for _, line := range strings.Split(info, "\n") {
		k, v, ok := strings.Cut(line, ":")
		if ok && strings.TrimSpace(k) == "iff" && strings.TrimSpace(v) == iface {
			return true
		}
	}
	return false
}

type tunHolderInfo struct {
	PID  int
	Comm string
}

// findTunHolderAt ищет процесс, держащий /dev/net/tun для интерфейса iface.
// Persistent plain tun, созданный NDMS на Keenetic OS 5, после остановки usque
// или ребута роутера остаётся в /sys/class/net без держателя → возвращает nil.
func findTunHolderAt(procRoot, iface string) *tunHolderInfo {
	fdDirs, _ := filepath.Glob(filepath.Join(procRoot, "[0-9]*", "fd"))
	for _, fdDir := range fdDirs {
		entries, err := os.ReadDir(fdDir)
		if err != nil {
			continue
		}
		pidDir := filepath.Dir(fdDir)
		for _, e := range entries {
			target, err := os.Readlink(filepath.Join(fdDir, e.Name()))
			if err != nil || target != "/dev/net/tun" {
				continue
			}
			info, err := os.ReadFile(filepath.Join(pidDir, "fdinfo", e.Name()))
			if err != nil || !fdinfoHasIff(string(info), iface) {
				continue
			}
			pid, _ := strconv.Atoi(filepath.Base(pidDir))
			name := "?"
			if comm, err := os.ReadFile(filepath.Join(pidDir, "comm")); err == nil {
				if c := strings.TrimSpace(string(comm)); c != "" {
					name = c
				}
			}
			return &tunHolderInfo{PID: pid, Comm: name}
		}
	}
	return nil
}

// sysNetDevType возвращает DEVTYPE из /sys/class/net/<iface>/uevent
// ("" — устройства нет или это plain tun без DEVTYPE).
func sysNetDevType(sysNet, iface string) string {
	data, err := os.ReadFile(filepath.Join(sysNet, iface, "uevent"))
	if err != nil {
		return ""
	}
	for _, line := range strings.Split(string(data), "\n") {
		if v, ok := strings.CutPrefix(line, "DEVTYPE="); ok {
			return strings.TrimSpace(v)
		}
	}
	return ""
}

func checkTunReadyForUsqueAt(procRoot, sysNet, iface string) error {
	if iface == "" {
		return nil
	}
	if held := findTunHolderAt(procRoot, iface); held != nil {
		return fmt.Errorf("интерфейс %s занят процессом %s (pid %d)", iface, held.Comm, held.PID)
	}
	if _, err := os.Stat(filepath.Join(sysNet, iface)); err == nil {
		if dt := sysNetDevType(sysNet, iface); dt != "" {
			return fmt.Errorf("интерфейс %s уже существует как устройство типа %s", iface, dt)
		}
	}
	return nil
}

// waitTunReadyForUsque ждёт освобождения tun-держателя (после завершения старого usque)
// и проверяет, что на имени iface нет чужого не-tun устройства (например DEVTYPE=amneziawg).
// Persistent plain tun без держателя (созданный NDMS OpkgTunN на OS 5) допускается:
// usque nativetun переподключится к нему через TUNSETIFF.
func waitTunReadyForUsque(ctx context.Context, iface string, limit time.Duration) error {
	return waitTunReadyForUsqueAt(ctx, "/proc", "/sys/class/net", iface, limit)
}

func waitTunReadyForUsqueAt(ctx context.Context, procRoot, sysNet, iface string, limit time.Duration) error {
	if iface == "" {
		return nil
	}
	lastErr := checkTunReadyForUsqueAt(procRoot, sysNet, iface)
	if lastErr == nil {
		return nil
	}
	timer := time.NewTimer(limit)
	defer timer.Stop()
	tick := time.NewTicker(50 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-timer.C:
			return lastErr
		case <-tick.C:
			lastErr = checkTunReadyForUsqueAt(procRoot, sysNet, iface)
			if lastErr == nil {
				return nil
			}
		}
	}
}
