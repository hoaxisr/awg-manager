//go:build linux

package terminal

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// stubScript — если задано, подставной ttyd выполняет эту команду своим
// ребёнком (как login с оболочкой) и выходит с её кодом.
const stubScript = "AWGM_TEST_TTYD_RUN"

// stubStopGate — если задано, подставной ttyd после SIGTERM создаёт
// «<путь>.term» и живёт, пока не появится сам файл.
const stubStopGate = "AWGM_TEST_TTYD_STOP_GATE"

// Тестовый бинарь, запущенный под именем ttyd, — подставной ttyd: слушает
// свой --port и живёт, пока не завершат.
func TestMain(m *testing.M) {
	if filepath.Base(os.Args[0]) == ttydBinary {
		runStubTtyd()
	}
	testutil.Main(m)
}

func runStubTtyd() {
	if script := os.Getenv(stubScript); script != "" {
		out, err := exec.Command("sh", "-c", script).CombinedOutput()
		fmt.Print(string(out))
		if err != nil {
			os.Exit(1)
		}
		os.Exit(0)
	}
	term := make(chan os.Signal, 1)
	signal.Notify(term, syscall.SIGTERM)
	ln, err := net.Listen("tcp", "127.0.0.1:"+os.Args[slices.Index(os.Args, "--port")+1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	go func() {
		for {
			if c, err := ln.Accept(); err == nil {
				c.Close()
			}
		}
	}()
	<-term
	if gate := os.Getenv(stubStopGate); gate != "" {
		_ = os.WriteFile(gate+".term", nil, 0o644)
		for {
			if _, err := os.Stat(gate); err == nil {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
	}
	os.Exit(0)
}

type nopLog struct{}

func (nopLog) AppLog(logging.Level, string, string, string, string, string) {}

// useStubTtyd кладёт подставной ttyd в PATH и уводит менеджер на свободный порт.
func useStubTtyd(t *testing.T) (ttyd string) {
	t.Helper()
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	ttyd = filepath.Join(dir, ttydBinary)
	if err := os.Symlink(self, ttyd); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", dir+":"+os.Getenv("PATH"))
	old := ttydPort
	ttydPort = testutil.FreePort(t)
	t.Cleanup(func() { ttydPort = old })
	return ttyd
}

func newTestManager(t *testing.T) *ManagerImpl {
	m := New(nopLog{})
	t.Cleanup(func() {
		_ = m.Stop(context.Background())
		testutil.WaitFor(t, func() bool { return !m.IsRunning() }, "подставной ttyd не остановлен")
	})
	return m
}

// fakeProc — каталог вида /proc с одним процессом.
func fakeProc(t *testing.T, pid, ppid int, args ...string) {
	t.Helper()
	root := t.TempDir()
	dir := filepath.Join(root, strconv.Itoa(pid))
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	for name, body := range map[string]string{
		"cmdline": strings.Join(args, "\x00") + "\x00",
		"status":  fmt.Sprintf("Name:\tttyd\nPid:\t%d\nPPid:\t%d\n", pid, ppid),
	} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	old := procDir
	procDir = root
	t.Cleanup(func() { procDir = old })
}

func TestOrphanTtyd_OnlyOurs(t *testing.T) {
	own := append([]string{"ttyd"}, ttydArgs(7681, "/bin/login")...)
	for _, c := range []struct {
		name string
		ppid int
		args []string
		want bool
	}{
		{"нынешний запуск", 1, own, true},
		{"прежний, --once", 1, strings.Fields("ttyd --writable -d 3 --port 7681 --interface lo --once /bin/login"), true},
		{"прежний, без -d, другой порт", 1, strings.Fields("/opt/bin/ttyd --writable --port 7690 --interface lo --once login"), true},
		{"родитель жив", 4242, own, false},
		{"чужой порт", 1, strings.Fields("ttyd --writable -d 3 --port 8080 --interface lo /bin/login"), false},
		{"чужая команда", 1, strings.Fields("ttyd --writable -d 3 --port 7681 --interface lo /opt/bin/htop"), false},
		{"чужие аргументы", 1, strings.Fields("ttyd --writable -c user:pass --port 7681 --interface lo /bin/login"), false},
		{"наши аргументы не у ttyd", 1, append([]string{"sh", "ttyd"}, own[1:]...), false},
	} {
		fakeProc(t, 777, c.ppid, c.args...)
		if got := len(orphanTtyd()) == 1; got != c.want {
			t.Errorf("%s: сирота = %v, want %v", c.name, got, c.want)
		}
	}
}

// Осиротевший ttyd нынешнего вида держит порт: Start снимает его, дожидается
// порта и поднимает свой.
func TestStart_ReplacesOrphan(t *testing.T) {
	ttyd := useStubTtyd(t)
	args := ttydArgs(ttydPort, "/bin/login")
	orphan := exec.Command(ttyd, args...)
	if err := orphan.Start(); err != nil {
		t.Fatal(err)
	}
	exited := make(chan struct{})
	go func() { _ = orphan.Wait(); close(exited) }()
	t.Cleanup(func() { _ = orphan.Process.Kill(); <-exited })
	addr := fmt.Sprintf("127.0.0.1:%d", ttydPort)
	testutil.WaitFor(t, func() bool {
		c, err := net.Dial("tcp", addr)
		if err != nil {
			return false
		}
		c.Close()
		return true
	}, "сирота не заняла порт")
	fakeProc(t, orphan.Process.Pid, 1, append([]string{"ttyd"}, args...)...)

	m := newTestManager(t)
	if _, err := m.Start(context.Background()); err != nil {
		t.Fatalf("Start при занятом сиротой порте: %v", err)
	}
	<-exited
	if !m.IsRunning() {
		t.Fatal("свой ttyd не запущен")
	}
}

// onDyingThread выполняет fn на потоке, который умрёт вслед за ней, и
// возвращает его tid. Главный поток Go не завершает — тогда он остаётся занят,
// а fn уходит на другой.
func onDyingThread(fn func()) int {
	tid := make(chan int, 1)
	go func() {
		runtime.LockOSThread() // без Unlock: поток умирает вместе с горутиной
		if id := syscall.Gettid(); id != os.Getpid() {
			fn()
			tid <- id
			return
		}
		tid <- onDyingThread(fn)
	}()
	return <-tid
}

// Pdeathsig приходит, когда умирает ПОТОК, создавший процесс
// (golang/go#27505): ttyd обязан пережить поток, из которого звали Start.
func TestStart_SurvivesCallerThread(t *testing.T) {
	useStubTtyd(t)
	m := newTestManager(t)
	errc := make(chan error, 1)
	tid := onDyingThread(func() {
		_, err := m.Start(context.Background())
		errc <- err
	})
	if err := <-errc; err != nil {
		t.Fatal(err)
	}
	task := fmt.Sprintf("/proc/self/task/%d", tid)
	testutil.WaitFor(t, func() bool { _, err := os.Stat(task); return err != nil }, "поток вызывающего жив")
	time.Sleep(500 * time.Millisecond) // sleep-ok: окно, за которое ttyd умер бы от сигнала; зелёным тест ложно не станет
	if !m.IsRunning() {
		t.Fatal("ttyd умер вместе с потоком вызывающего")
	}
}

// Start во время остановки поднимает новый ttyd, а не отдаёт порт уходящего.
func TestStart_DuringStopWaitsForExit(t *testing.T) {
	useStubTtyd(t)
	gate := filepath.Join(t.TempDir(), "gate")
	t.Setenv(stubStopGate, gate)
	m := newTestManager(t)
	ctx := context.Background()
	if _, err := m.Start(ctx); err != nil {
		t.Fatal(err)
	}
	stopped := make(chan error, 1)
	go func() { stopped <- m.Stop(ctx) }()
	testutil.WaitFor(t, func() bool { _, err := os.Stat(gate + ".term"); return err == nil }, "ttyd не получил SIGTERM")

	started := make(chan error, 1)
	go func() { _, err := m.Start(ctx); started <- err }()
	time.Sleep(300 * time.Millisecond) // sleep-ok: Start успевает вернуть порт уходящего ttyd; зелёным тест ложно не станет
	if err := os.WriteFile(gate, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := <-stopped; err != nil {
		t.Fatal(err)
	}
	if err := <-started; err != nil {
		t.Fatalf("Start во время остановки: %v", err)
	}
	if !m.IsRunning() {
		t.Fatal("Start отчитался об успехе, а ttyd не запущен")
	}
	// Новый ttyd — обычный: повторный Start не ждёт ничьей остановки.
	again, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	if _, err := m.Start(again); err != nil {
		t.Fatalf("повторный Start: %v", err)
	}
}

// Ждущий остановки Start не переживает отмену запроса.
func TestStart_DuringStopHonoursContext(t *testing.T) {
	useStubTtyd(t)
	gate := filepath.Join(t.TempDir(), "gate")
	t.Setenv(stubStopGate, gate)
	m := newTestManager(t)
	if _, err := m.Start(context.Background()); err != nil {
		t.Fatal(err)
	}
	stopped := make(chan error, 1)
	go func() { stopped <- m.Stop(context.Background()) }()
	testutil.WaitFor(t, func() bool { _, err := os.Stat(gate + ".term"); return err == nil }, "ttyd не получил SIGTERM")
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := m.Start(ctx); !errors.Is(err, context.Canceled) {
		t.Errorf("err = %v, want context.Canceled", err)
	}
	if err := os.WriteFile(gate, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	<-stopped
}

// ttyd не реагирует на SIGTERM: Stop убивает его и возвращается, когда его уже нет.
func TestStop_WaitsAfterKill(t *testing.T) {
	useStubTtyd(t)
	t.Setenv(stubStopGate, filepath.Join(t.TempDir(), "gate"))
	old := stopTimeout
	stopTimeout = 200 * time.Millisecond
	t.Cleanup(func() { stopTimeout = old })
	m := newTestManager(t)
	if _, err := m.Start(context.Background()); err != nil {
		t.Fatal(err)
	}
	if err := m.Stop(context.Background()); err != nil {
		t.Fatal(err)
	}
	if m.IsRunning() {
		t.Fatal("Stop вернулся раньше, чем ttyd завершился")
	}
}

// Процесс не вышел и после SIGKILL (завис в ядре): Stop держит только срок ctx.
func TestStop_HonoursContextAfterKill(t *testing.T) {
	old := stopTimeout
	stopTimeout = time.Millisecond
	t.Cleanup(func() { stopTimeout = old })
	cmd := exec.Command("sleep", "600")
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = cmd.Wait() }()
	m := newTestManager(t)
	m.cmd, m.exited = cmd, make(chan struct{})
	defer func() { m.cmd = nil }()
	ctx, cancel := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel()
	if err := m.Stop(ctx); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("err = %v, want DeadlineExceeded", err)
	}
}

// Сеанс один; освобождает его только тот, кто занял.
func TestAcquireSession(t *testing.T) {
	m := New(nopLog{})
	release, ok := m.AcquireSession()
	if !ok || !m.HasActiveSession() {
		t.Fatal("свободный сеанс не занят")
	}
	if _, ok := m.AcquireSession(); ok {
		t.Fatal("сеанс отдан дважды")
	}
	release()
	if m.HasActiveSession() {
		t.Fatal("сеанс не освобождён")
	}
	if _, ok := m.AcquireSession(); !ok {
		t.Fatal("освобождённый сеанс не занять")
	}
	release()
	if !m.HasActiveSession() {
		t.Fatal("повторное освобождение сняло чужой сеанс")
	}
}
