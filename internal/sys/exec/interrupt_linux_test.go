//go:build linux

package exec

import (
	"context"
	"errors"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/testutil"
)

func TestMain(m *testing.M) { testutil.Main(m) }

// eventCtx — контекст, который кончается по событию, а не по часам: команда к
// этому моменту уже точно готова принять сигнал. reason — чем он кончается.
type eventCtx struct {
	context.Context
	done   chan struct{}
	reason error
}

func (c eventCtx) Done() <-chan struct{} { return c.done }

func (c eventCtx) Err() error {
	select {
	case <-c.done:
		return c.reason
	default:
		return nil
	}
}

// runScript исполняет сценарий sh; срок выходит, когда сценарий создал $DIR/ready.
func runScript(t *testing.T, dir, script string, opts Options) error {
	t.Helper()
	return runScriptUntil(t, context.DeadlineExceeded, dir, script, opts)
}

func runScriptUntil(t *testing.T, reason error, dir, script string, opts Options) error {
	t.Helper()
	// Прогон из фона оболочки наследует игнорирование SIGINT, а sh такой сигнал
	// перехватить не может. Notify возвращает потомкам действие по умолчанию.
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, syscall.SIGINT)
	defer signal.Stop(sig)

	ctx := eventCtx{context.Background(), make(chan struct{}), reason}
	opts.Timeout = time.Hour
	opts.Env = append(os.Environ(), "DIR="+dir)
	res := make(chan error, 1)
	go func() {
		_, err := RunWithOptions(ctx, "/bin/sh", []string{"-c", script}, opts)
		res <- err
	}()
	testutil.WaitFor(t, func() bool { return exists(dir, "ready") }, "сценарий не запустился")
	close(ctx.done)
	select {
	case err := <-res:
		return err
	case <-time.After(time.Minute):
		t.Fatal("команда не снята по сроку")
		return nil
	}
}

func exists(dir, name string) bool {
	_, err := os.Stat(filepath.Join(dir, name))
	return err == nil
}

// gone — процесса с номером из файла больше нет (подобранный или зомби).
func gone(t *testing.T, dir, name string) func() bool {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(dir, name))
	if err != nil {
		t.Fatal(err)
	}
	pid := strings.TrimSpace(string(b))
	return func() bool {
		stat, err := os.ReadFile("/proc/" + pid + "/stat")
		if err != nil {
			return true
		}
		_, rest, _ := strings.Cut(string(stat), ") ")
		return strings.HasPrefix(rest, "Z")
	}
}

// Прерываемая команда успевает дописать своё состояние; потомок, не
// послушавшийся SIGINT, снимается вслед за ней.
func TestRun_InterruptLetsCommandFinishWriting(t *testing.T) {
	// Запись дольше срока ожидания труб: граница — своя.
	old := pipeWait
	pipeWait = 50 * time.Millisecond
	defer func() { pipeWait = old }()

	dir := t.TempDir()
	err := runScript(t, dir, `
trap 'sleep 0.5; echo saved > "$DIR/state"; exit 130' INT
(trap '' INT; while :; do sleep 0.05; done) >/dev/null 2>&1 &
echo $! > "$DIR/child"
: > "$DIR/ready"
while :; do sleep 0.05; done`, Options{InterruptGrace: time.Minute})
	if !errors.Is(err, ErrTimeout) {
		t.Fatalf("err = %v, want ErrTimeout", err)
	}
	if b, _ := os.ReadFile(filepath.Join(dir, "state")); string(b) != "saved\n" {
		t.Fatalf("состояние не дописано: %q", b)
	}
	testutil.WaitFor(t, gone(t, dir, "child"), "потомок остался работать")
}

// Не послушавшаяся SIGINT команда снимается после границы вместе с потомком.
func TestRun_InterruptIgnoredIsKilled(t *testing.T) {
	dir := t.TempDir()
	err := runScript(t, dir, `
trap '' INT
(while :; do sleep 0.05; done) &
echo $! > "$DIR/child"; echo $$ > "$DIR/self"
: > "$DIR/ready"
while :; do sleep 0.05; done`, Options{InterruptGrace: 200 * time.Millisecond})
	if !errors.Is(err, ErrTimeout) {
		t.Fatalf("err = %v, want ErrTimeout", err)
	}
	testutil.WaitFor(t, gone(t, dir, "self"), "команда осталась работать")
	testutil.WaitFor(t, gone(t, dir, "child"), "потомок остался работать")
}

// Команда дописала и вышла, а вывод держат её потомки: границу не ждём.
// Потомок из группы снимается, ушедшему в свой сеанс даётся срок ожидания труб.
func TestRun_InterruptDoesNotWaitForPipeHolders(t *testing.T) {
	old := pipeWait
	pipeWait = 50 * time.Millisecond
	defer func() { pipeWait = old }()

	for _, tc := range []struct{ name, start string }{
		{"потомок в группе", `sh -c 'trap "" INT; echo $$ > "$DIR/child"; while :; do sleep 0.05; done' &`},
		{"потомок в своём сеансе", `setsid sh -c 'echo $$ > "$DIR/child"; while [ -d "$DIR" ]; do sleep 0.05; done' &`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			err := runScript(t, dir, `
trap 'echo saved > "$DIR/state"; exit 130' INT
`+tc.start+`
while [ ! -s "$DIR/child" ]; do sleep 0.05; done
: > "$DIR/ready"
while :; do sleep 0.05; done`, Options{InterruptGrace: time.Hour})
			if !errors.Is(err, ErrTimeout) {
				t.Fatalf("err = %v, want ErrTimeout", err)
			}
			if !exists(dir, "state") {
				t.Fatal("состояние не дописано")
			}
		})
	}
}

// Отмена вызывающим — то же самое: ни команды, ни потомков не остаётся.
func TestRun_InterruptOnCancelLeavesNothing(t *testing.T) {
	dir := t.TempDir()
	err := runScriptUntil(t, context.Canceled, dir, `
trap 'echo saved > "$DIR/state"; exit 130' INT
(trap '' INT; while :; do sleep 0.05; done) >/dev/null 2>&1 &
echo $! > "$DIR/child"
: > "$DIR/ready"
while :; do sleep 0.05; done`, Options{InterruptGrace: time.Minute})
	if err == nil {
		t.Fatal("отменённая команда вернулась без ошибки")
	}
	if !exists(dir, "state") {
		t.Fatal("состояние не дописано")
	}
	testutil.WaitFor(t, gone(t, dir, "child"), "потомок остался работать")
}

// Остальные команды снимаются сразу, без SIGINT.
func TestRun_WithoutInterruptKillsAtOnce(t *testing.T) {
	dir := t.TempDir()
	err := runScript(t, dir, `
trap 'echo saved > "$DIR/state"; exit 130' INT
: > "$DIR/ready"
while :; do sleep 0.05; done`, Options{})
	if !errors.Is(err, ErrTimeout) {
		t.Fatalf("err = %v, want ErrTimeout", err)
	}
	if exists(dir, "state") {
		t.Fatal("команда получила SIGINT")
	}
}
