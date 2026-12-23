package terminal

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net"
	"os/exec"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
)

const (
	ttydBinary  = "ttyd"
	loginBinary = "login"
	opkgBinary  = "opkg"
	// First start after opkg install can be noticeably slower on some Keenetic models.
	startTimeout = 10 * time.Second
	// Retry once to hide transient cold-start failures without masking persistent errors.
	startAttempts  = 2
	startRetryWait = 1 * time.Second

	logGroup    = "terminal"
	logSubgroup = ""
)

// stopTimeout — сколько ждать выхода ttyd после SIGTERM до SIGKILL.
// Переменная — тесты укорачивают.
var stopTimeout = 5 * time.Second

// ttydPort is the SINGLE fixed port we reserve for ttyd. The previous
// port-range search [7681..7690] let orphan ttyd processes from
// nechistogo-zавершённых awg-manager runs occupy slots one-by-one,
// up to 10 zombies. With a fixed port + killOrphanTtyd at startup,
// at most one ttyd process exists at any time.
// Переменная — тесты подменяют порт.
var ttydPort = 7681

// ttydArgs — аргументы нашего ttyd. По ним же его узнают orphanTtyd и prerm
// пакета (entware/control/prerm) — менять вместе.
//
// `-d 3` keeps the lws log mask at ERR|WARN only. Without it the
// default mask includes NOTICE, and Entware's libwebsockets build
// emits N-level messages straight into syslog (router log) —
// bypassing our cmd.Stderr redirect. Most of the spam is the lws
// captive-portal-detection probe to connectivitycheck.android.com
// firing on every terminal session start. Level-mask gates messages
// before any emit function, so suppressing NOTICE silences syslog,
// stderr, and any other emit channel at once. ERR+WARN still surface
// real failures into stderr (collected in syncBuffer for diagnostics).
//
// БЕЗ --once: с ним ttyd выходил бы вместе с первым же соединением. Без него
// обрыв (сон вкладки, обрыв прокси) завершает только оболочку этого
// соединения, а ttyd ждёт следующего — фронт переподключается без ручного
// Start и получает новый вход (#588). Безопасность не ослаблена: ttyd слушает
// только lo, доступ — через наш авторизованный single-session прокси; явный
// Stop (крестик, уход со страницы) и Shutdown-хук по-прежнему гасят процесс.
func ttydArgs(port int, login string) []string {
	return []string{"--writable", "-d", "3", "--port", strconv.Itoa(port), "--interface", "lo", login}
}

// ManagerImpl implements the Manager interface.
type ManagerImpl struct {
	log  logging.AppLogger
	mu   sync.Mutex
	cmd  *exec.Cmd
	port int
	// exited закроется, когда процесс cmd завершится и состояние о нём стёрто.
	exited chan struct{}
	// stopping — cmd уже останавливают: его порт новому сеансу отдавать нельзя.
	stopping bool
	// session — занявший сеанс; nil — сеанс свободен.
	session *session
}

// session — отметка владельца сеанса. Не пустая: у пустых структур адреса
// могут совпасть.
type session struct{ _ byte }

// IsInstalled checks if ttyd is available via PATH lookup.
func (m *ManagerImpl) IsInstalled(ctx context.Context) bool {
	_, err := exec.LookPath(ttydBinary)
	return err == nil
}

// Install runs opkg update and opkg install ttyd.
func (m *ManagerImpl) Install(ctx context.Context) error {
	m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "install", "ttyd", "installing ttyd via opkg")
	output, err := opkg.InstallFresh(ctx, opkgBinary, "ttyd")
	if err != nil {
		m.log.AppLog(logging.LevelWarn, logGroup, logSubgroup, "install", "ttyd", "opkg install failed: "+output)
		return fmt.Errorf("opkg install ttyd failed: %w: %.2048s", err, output)
	}
	m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "install", "ttyd", "ttyd installed successfully")
	return nil
}

// Start launches ttyd on the reserved port. Kills any orphan ttyd
// processes from prior unclean shutdowns of awg-manager before binding —
// see killOrphanTtyd.
func (m *ManagerImpl) Start(ctx context.Context) (int, error) {
	m.mu.Lock()
	defer m.mu.Unlock()

	for m.cmd != nil && m.stopping {
		exited := m.exited
		m.mu.Unlock()
		select {
		case <-exited:
		case <-ctx.Done():
		}
		m.mu.Lock()
		if err := ctx.Err(); err != nil {
			return 0, err
		}
	}
	if m.cmd != nil {
		m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "start", "ttyd", fmt.Sprintf("already running on port %d", m.port))
		return m.port, nil // already running
	}

	// Reap orphan ttyd zombies before claiming the port. No-op on success
	// path; logs how many were killed when there were any.
	var portWait time.Duration
	if killed := killOrphanTtyd(); len(killed) > 0 {
		pids := make([]string, len(killed))
		for i, p := range killed {
			pids[i] = strconv.Itoa(p)
		}
		m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "cleanup", "ttyd",
			fmt.Sprintf("killed %d orphan ttyd process(es): %s", len(killed), strings.Join(pids, ", ")))
		// Порт убитого процесса ядро освобождает не сразу.
		portWait = stopTimeout
	}

	m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "start", "ttyd", "starting ttyd")

	var lastErr error
	for attempt := 1; attempt <= startAttempts; attempt++ {
		port, err := m.claimPort(portWait)
		if err != nil {
			return 0, err
		}

		// Collect ttyd output so API errors include real failure reason (not generic timeout).
		output := &syncBuffer{}
		loginPath := resolveLoginBinary()
		cmd := exec.Command(ttydBinary, ttydArgs(port, loginPath)...)
		cmd.Stdout = output
		cmd.Stderr = output
		// Унаследуй вывод кто-то ещё, выхода ttyd ждали бы, пока жив и он.
		cmd.WaitDelay = stopTimeout
		setTerminalSysProcAttr(cmd)

		exited := make(chan struct{})
		if err := m.runTtyd(cmd, exited); err != nil {
			lastErr = fmt.Errorf("failed to start ttyd: %w", err)
			break
		}

		m.cmd = cmd
		m.port = port
		m.exited = exited
		m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "start", "ttyd", fmt.Sprintf("ttyd started on port %d (pid %d)", port, cmd.Process.Pid))

		// Wait for ttyd to be ready and fail fast if process exits immediately.
		m.mu.Unlock()
		ready, reason := m.waitForReady(ctx, cmd, port, output)
		m.mu.Lock()
		if ready {
			return port, nil
		}

		if m.cmd == cmd {
			m.forgetTtyd()
		}
		if cmd.Process != nil {
			_ = cmd.Process.Kill()
		}

		lastErr = fmt.Errorf("ttyd failed to start: %s", reason)
		if attempt < startAttempts {
			m.log.AppLog(logging.LevelWarn, logGroup, logSubgroup, "start", "ttyd", fmt.Sprintf("attempt %d/%d failed: %s", attempt, startAttempts, reason))
			m.mu.Unlock()
			time.Sleep(startRetryWait)
			m.mu.Lock()
			continue
		}
	}

	if lastErr == nil {
		lastErr = fmt.Errorf("ttyd failed to start")
	}
	m.log.AppLog(logging.LevelWarn, logGroup, logSubgroup, "start", "ttyd", lastErr.Error())
	return 0, lastErr
}

// waitForReady polls ttyd port until it accepts connections, exits, or times out.
// Distinguishing "exit before bind" vs "timeout" makes diagnostics actionable.
func (m *ManagerImpl) waitForReady(ctx context.Context, cmd *exec.Cmd, port int, output *syncBuffer) (bool, string) {
	addr := fmt.Sprintf("127.0.0.1:%d", port)
	deadline := time.Now().Add(startTimeout)
	for time.Now().Before(deadline) {
		if err := ctx.Err(); err != nil {
			return false, "startup canceled: " + err.Error()
		}

		conn, err := net.DialTimeout("tcp", addr, 200*time.Millisecond)
		if err == nil {
			conn.Close()
			return true, ""
		}

		if !isProcessAlive(cmd) {
			reason := "process exited before opening port"
			if out := summarizeOutput(output.String()); out != "" {
				reason = reason + ": " + out
			}
			return false, reason
		}
		time.Sleep(50 * time.Millisecond)
	}

	reason := "timeout waiting for ttyd to open the port"
	if out := summarizeOutput(output.String()); out != "" {
		reason = reason + ": " + out
	}
	return false, reason
}

func isProcessAlive(cmd *exec.Cmd) bool {
	if cmd == nil || cmd.Process == nil {
		return false
	}

	err := cmd.Process.Signal(syscall.Signal(0))
	if err == nil {
		return true
	}

	return errors.Is(err, syscall.EPERM)
}

func summarizeOutput(output string) string {
	cleaned := strings.TrimSpace(output)
	if cleaned == "" {
		return ""
	}

	cleaned = strings.ReplaceAll(cleaned, "\n", "; ")
	cleaned = strings.ReplaceAll(cleaned, "\r", "")
	if len(cleaned) > 240 {
		cleaned = cleaned[:240] + "..."
	}
	return cleaned
}

// resolveLoginBinary finds a login executable across firmware variants.
// Path layout differs between routers (/bin, /usr/bin, /opt/bin), so avoid hardcoding one path.
func resolveLoginBinary() string {
	candidates := []string{
		"/bin/login",
		"/usr/bin/login",
		"/opt/bin/login",
		loginBinary, // PATH fallback
	}

	for _, candidate := range candidates {
		if path, err := exec.LookPath(candidate); err == nil {
			return path
		}
	}

	return loginBinary
}

// syncBuffer is a tiny concurrent-safe buffer for ttyd stdout/stderr capture.
// waitForReady reads it while the process can still be writing.
type syncBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (b *syncBuffer) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.b.Write(p)
}

func (b *syncBuffer) String() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.b.String()
}

// runTtyd запускает cmd и в фоне ждёт его выхода (crash/kill). Pdeathsig
// привязан к потоку ОС, создавшему процесс, а не к нашему процессу
// (golang/go#27505), поэтому поток закреплён, пока ttyd жив.
func (m *ManagerImpl) runTtyd(cmd *exec.Cmd, exited chan<- struct{}) error {
	started := make(chan error)
	go func() {
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		err := cmd.Start()
		started <- err
		if err == nil {
			m.waitForExit(cmd)
			close(exited)
		}
	}()
	return <-started
}

// waitForExit waits for the ttyd process to finish, then cleans up state.
func (m *ManagerImpl) waitForExit(cmd *exec.Cmd) {
	_ = cmd.Wait()

	m.mu.Lock()
	defer m.mu.Unlock()

	// Only clear if this is still the current process (not replaced by a new Start).
	if m.cmd == cmd {
		pid := 0
		if cmd.Process != nil {
			pid = cmd.Process.Pid
		}
		m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "exit", "ttyd", fmt.Sprintf("ttyd process exited (pid %d)", pid))
		m.forgetTtyd()
	}
}

// forgetTtyd стирает состояние о завершившемся ttyd. Must be called with mu held.
func (m *ManagerImpl) forgetTtyd() {
	m.cmd = nil
	m.port = 0
	m.session = nil
	m.stopping = false
}

// Stop kills the running ttyd process and waits until it is gone.
func (m *ManagerImpl) Stop(ctx context.Context) error {
	m.mu.Lock()
	if m.cmd == nil || m.cmd.Process == nil {
		m.mu.Unlock()
		return nil
	}

	proc, exited := m.cmd.Process, m.exited
	pid := proc.Pid
	m.stopping = true
	m.mu.Unlock() // Release lock before waiting — waitForExit also needs it.

	m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "stop", "ttyd", fmt.Sprintf("stopping ttyd (pid %d)", pid))

	// SIGTERM first.
	_ = terminateProcess(proc)

	// Wait for graceful exit or force kill.
	select {
	case <-exited:
		return nil
	case <-time.After(stopTimeout):
	}
	m.log.AppLog(logging.LevelWarn, logGroup, logSubgroup, "stop", "ttyd", "ttyd did not exit gracefully, sending SIGKILL")
	_ = proc.Kill()
	select {
	case <-exited:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

// Shutdown gracefully stops ttyd on app exit.
func (m *ManagerImpl) Shutdown(ctx context.Context) error {
	if m.IsRunning() {
		m.log.AppLog(logging.LevelInfo, logGroup, logSubgroup, "shutdown", "ttyd", "shutting down ttyd")
	}
	return m.Stop(ctx)
}

// IsRunning returns true if ttyd process is alive.
func (m *ManagerImpl) IsRunning() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.cmd != nil
}

// HasActiveSession returns true if a WebSocket proxy session is in progress.
func (m *ManagerImpl) HasActiveSession() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.session != nil
}

// AcquireSession занимает единственный сеанс; ok=false — он уже занят. release
// освобождает только своё занятие, звать его можно повторно.
func (m *ManagerImpl) AcquireSession() (release func(), ok bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.session != nil {
		return nil, false
	}
	own := &session{}
	m.session = own
	return func() {
		m.mu.Lock()
		defer m.mu.Unlock()
		if m.session == own {
			m.session = nil
		}
	}, true
}

// Port returns the current ttyd port.
func (m *ManagerImpl) Port() int {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.port
}

// claimPort returns the reserved ttyd port if it is free. Called after
// killOrphanTtyd, so a busy port here means something else (not our prior
// orphan) is holding it — surface as error rather than fall back to a
// different port. wait — сколько ждать, пока порт освободит убитая сирота.
// Must be called with mu held.
func (m *ManagerImpl) claimPort(wait time.Duration) (int, error) {
	deadline := time.Now().Add(wait)
	for {
		ln, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", ttydPort))
		if err == nil {
			ln.Close()
			return ttydPort, nil
		}
		if !time.Now().Before(deadline) {
			return 0, fmt.Errorf("port %d busy after orphan cleanup: %w", ttydPort, err)
		}
		time.Sleep(20 * time.Millisecond)
	}
}
