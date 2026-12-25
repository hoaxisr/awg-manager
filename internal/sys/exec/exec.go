// Package exec provides command execution with timeout support.
package exec

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"os/exec"
	"strings"
	"time"
)

var (
	// ErrTimeout indicates command exceeded timeout.
	ErrTimeout = errors.New("command timed out")

	// DefaultTimeout for commands.
	DefaultTimeout = 30 * time.Second

	// pipeWait — сколько ждать потомков, унаследовавших трубы вывода.
	pipeWait = 5 * time.Second
)

// Result holds command execution result.
type Result struct {
	Stdout   string
	Stderr   string
	ExitCode int
}

// Options for command execution.
type Options struct {
	Timeout time.Duration
	Env     []string
	Dir     string
	Stdin   io.Reader
	// InterruptGrace > 0 — по сроку или отмене группа процессов сначала получает
	// SIGINT и столько времени на то, чтобы дописать своё состояние, и только
	// потом SIGKILL. 0 — SIGKILL сразу.
	InterruptGrace time.Duration
	// SurviveParent — вывод команды идёт в файлы без имени, а не в трубы: демон
	// умер или остановлен — труба без читателя убила бы команду и её сценарии
	// на первой же записи (SIGPIPE), а в файл они допишут и закончат работу.
	SurviveParent bool
}

// Run executes command with default timeout.
func Run(ctx context.Context, name string, args ...string) (*Result, error) {
	return RunWithOptions(ctx, name, args, Options{})
}

// RunWithOptions executes command with custom options.
func RunWithOptions(ctx context.Context, name string, args []string, opts Options) (*Result, error) {
	timeout := opts.Timeout
	if timeout == 0 {
		timeout = DefaultTimeout
	}

	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	cmd := exec.CommandContext(ctx, name, args...)

	// Create new process group for proper cleanup (platform-specific).
	setCommandProcessGroup(cmd)

	// Even after Cancel kills the group, a detached descendant (double-fork
	// daemon) can keep the output pipes open. WaitDelay forces Wait to give
	// up on the pipes instead of blocking Run forever.
	cmd.WaitDelay = pipeWait

	if opts.InterruptGrace > 0 {
		interruptBeforeKill(cmd, opts.InterruptGrace)
	}

	if opts.Dir != "" {
		cmd.Dir = opts.Dir
	}
	if len(opts.Env) > 0 {
		cmd.Env = opts.Env
	} else {
		// Defence-in-depth: scrub dynamic linker variables from inherited env.
		// On Keenetic + Entware, a stale LD_LIBRARY_PATH=/lib:/usr/lib: (e.g. from
		// an opkg postinst-spawned restart, or a misguided init script) makes ld.so
		// load Keenetic system libraries (libssl, libcrypto) instead of Entware ones,
		// causing SIGSEGV/SIGBUS in curl and other Entware binaries. We never need
		// these vars to be inherited — Entware binaries find their libs via the
		// embedded /opt/lib/ld-linux-*.so interpreter and DT_RUNPATH.
		cmd.Env = scrubLinkerEnv(os.Environ())
	}
	if opts.Stdin != nil {
		cmd.Stdin = opts.Stdin
	}

	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	readBack := func() {}
	if opts.SurviveParent {
		outFile, err := unnamedFile()
		if err != nil {
			return &Result{}, err
		}
		defer outFile.Close()
		errFile, err := unnamedFile()
		if err != nil {
			return &Result{}, err
		}
		defer errFile.Close()
		cmd.Stdout, cmd.Stderr = outFile, errFile
		readBack = func() { readAll(&stdout, outFile); readAll(&stderr, errFile) }
	}

	err := cmd.Run()
	readBack()

	result := &Result{
		Stdout: stdout.String(),
		Stderr: stderr.String(),
	}

	if ctx.Err() == context.DeadlineExceeded {
		// Kill the process group to clean up any children (platform-specific).
		killCommandProcessGroup(cmd)
		return result, ErrTimeout
	}

	// The command itself exited successfully but a detached descendant still
	// holds the output pipes past WaitDelay (typical for init-script wrappers
	// that leave a daemon running). Treat as success; output may be truncated.
	if errors.Is(err, exec.ErrWaitDelay) {
		err = nil
	}

	if err != nil {
		if exitErr, ok := err.(*exec.ExitError); ok {
			result.ExitCode = exitErr.ExitCode()
		}
		return result, err
	}

	return result, nil
}

// unnamedFile — файл вывода: имя снято сразу, место освобождает ядро, когда
// файл закроет последний процесс, и убирать за умершим демоном нечего. /tmp —
// tmpfs (RAM), накопитель не изнашивается. Размер не ограничен намеренно: на
// отказ записи opkg выходит, не записав базу (opkg_message.c).
func unnamedFile() (*os.File, error) {
	f, err := os.CreateTemp("/tmp", "awgm-exec-*")
	if err != nil {
		return nil, fmt.Errorf("файл вывода команды: %w", err)
	}
	if err := os.Remove(f.Name()); err != nil {
		f.Close()
		return nil, fmt.Errorf("файл вывода команды: %w", err)
	}
	return f, nil
}

// readAll читает вывод с начала, не сдвигая позицию: она общая с потомками
// команды, которые могут ещё писать.
func readAll(buf *bytes.Buffer, f *os.File) {
	_, _ = buf.ReadFrom(io.NewSectionReader(f, 0, math.MaxInt64))
}

// FormatError enriches an error with stderr and exit code from the command result.
// Returns nil if err is nil.
func FormatError(result *Result, err error) error {
	if err == nil {
		return nil
	}
	if result == nil {
		return err
	}
	stderr := strings.TrimSpace(result.Stderr)
	if stderr != "" {
		return fmt.Errorf("%w (exit %d, stderr: %s)", err, result.ExitCode, stderr)
	}
	if result.ExitCode != 0 {
		return fmt.Errorf("%w (exit %d)", err, result.ExitCode)
	}
	return err
}

// Shell executes command in shell (sh -c).
func Shell(ctx context.Context, command string) (*Result, error) {
	return Run(ctx, "sh", "-c", command)
}

// scrubLinkerEnv returns a copy of env with dynamic-linker variables removed.
// See the comment in RunWithOptions for the rationale.
func scrubLinkerEnv(env []string) []string {
	out := make([]string, 0, len(env))
	for _, e := range env {
		if strings.HasPrefix(e, "LD_LIBRARY_PATH=") || strings.HasPrefix(e, "LD_PRELOAD=") {
			continue
		}
		out = append(out, e)
	}
	return out
}
