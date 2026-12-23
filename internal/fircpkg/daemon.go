package fircpkg

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// FlagPath — метка «выключено» пакета firc: есть файл — S99firc start демон не
// запускает (п. 6.7 спеки). Уже работающий демон метка не останавливает.
const FlagPath = "/opt/etc/firc/disabled"

// LegacyFlagPath — та же метка у прежнего рантайма.
const LegacyFlagPath = "/opt/etc/firc/.awgm-disabled"

// SocketPath — сокет API демона firc (RUNDIR скрипта S99firc).
const SocketPath = "/tmp/firc/firc.sock"

const (
	initScript = "/opt/etc/init.d/S99firc"
	daemonName = "fircd"
	// readyTimeout — START_BUDGET скрипта S99firc (60 с) и запас 5 с, как у
	// его собственного ожидания.
	readyTimeout = 65 * time.Second
	readyPoll    = 100 * time.Millisecond
	dialTimeout  = time.Second
	// procCacheTTL — сколько верен ответ «процесса fircd нет»: status при
	// остановленном демоне иначе читал бы /proc/*/cmdline всех процессов на
	// каждый запрос (до раза в секунду на подсказках хода операции).
	procCacheTTL = 2 * time.Second
)

// ControlTimeout — срок запуска, остановки и сверки AWGM Route: запуск ждёт
// сокета до START_BUDGET S99firc (60 с) и ещё readyTimeout своего ожидания.
const ControlTimeout = 60*time.Second + readyTimeout

// ErrForeignDaemon — fircd работает, а скрипта пакета нет: остановить его
// панели нечем.
var ErrForeignDaemon = errors.New("fircd запущен не из пакета firc — остановите его вручную")

// Daemon — демон пакета firc и его автостарт.
type Daemon interface {
	// Start снимает метку, запускает демон и ждёт сокета; при сбое метка,
	// если была, возвращается.
	Start(ctx context.Context) error
	// Stop останавливает демон, метку не трогает.
	Stop(ctx context.Context) error
	Running(ctx context.Context) bool
	SetAutostart(on bool) error
	Autostart() bool
}

// Runner выполняет команду и отдаёт её вывод.
type Runner func(ctx context.Context, name string, args ...string) ([]byte, error)

type initDaemon struct {
	root string
	run  Runner
	flag func() string

	readyTimeout, poll time.Duration

	// noProcUntil — до какого времени верен последний ответ «процесса fircd
	// нет» (procCacheTTL). Start и Stop его сбрасывают; демон, поднятый мимо
	// них (opkg postinst, руками), до появления сокета виден с опозданием
	// не больше procCacheTTL. Под mu.
	mu          sync.Mutex
	noProcUntil time.Time
}

// NewInitDaemon — демон через /opt/etc/init.d/S99firc под корнем root ("" —
// сам роутер). flag отдаёт путь метки по текущему состоянию пакета: FlagPath
// или LegacyFlagPath.
func NewInitDaemon(root string, run Runner, flag func() string) Daemon {
	return &initDaemon{root: root, run: run, flag: flag, readyTimeout: readyTimeout, poll: readyPoll}
}

func (d *initDaemon) path(p string) string { return filepath.Join(d.root, p) }

func (d *initDaemon) flagPath() string { return d.path(d.flag()) }

// flagged — есть ли метка. Не смогли прочитать — выключено: запустить демон
// вопреки намерению хуже, чем не запустить.
func flagged(p string) bool {
	_, err := os.Lstat(p)
	return !errors.Is(err, os.ErrNotExist)
}

func (d *initDaemon) Autostart() bool { return !flagged(d.flagPath()) }

func (d *initDaemon) SetAutostart(on bool) error {
	p := d.flagPath()
	if on {
		return removeFlag(p)
	}
	if err := storage.AtomicWritePerm(p, nil, storage.FilePermission); err != nil {
		return fmt.Errorf("метка %s: %w", p, err)
	}
	return nil
}

// removeFlag снимает метку и синкает каталог: иначе после пропадания питания
// метка вернулась бы, и включённый AWGM Route не поднялся бы.
func removeFlag(p string) error {
	if err := os.Remove(p); err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil
		}
		return fmt.Errorf("снять метку %s: %w", p, err)
	}
	dir, err := os.Open(filepath.Dir(p))
	if err != nil {
		return fmt.Errorf("снять метку %s: %w", p, err)
	}
	defer dir.Close()
	if err := dir.Sync(); err != nil {
		return fmt.Errorf("снять метку %s: %w", p, err)
	}
	return nil
}

// forgetNoProc сбрасывает запомненное «процесса нет».
func (d *initDaemon) forgetNoProc() {
	d.mu.Lock()
	d.noProcUntil = time.Time{}
	d.mu.Unlock()
}

func (d *initDaemon) Start(ctx context.Context) error {
	defer d.forgetNoProc()
	p := d.flagPath()
	had := flagged(p)
	err := func() error {
		if had {
			if err := removeFlag(p); err != nil {
				return err
			}
		}
		return d.start(ctx)
	}()
	// Любой сбой после снятия метки (в том числе синка каталога) её возвращает.
	if err != nil && had && !flagged(p) {
		if rerr := storage.AtomicWritePerm(p, nil, storage.FilePermission); rerr != nil {
			err = errors.Join(err, fmt.Errorf("вернуть метку %s: %w", p, rerr))
		}
	}
	return err
}

func (d *initDaemon) start(ctx context.Context) error {
	script := d.path(initScript)
	if out, err := d.run(ctx, script, "start"); err != nil {
		if s := strings.TrimSpace(string(out)); s != "" {
			return fmt.Errorf("%s start: %w (%s)", script, err, s)
		}
		return fmt.Errorf("%s start: %w", script, err)
	}
	deadline := time.Now().Add(d.readyTimeout)
	for !d.ready(ctx) {
		if time.Now().After(deadline) {
			return fmt.Errorf("%s не ответил за %s", d.path(SocketPath), d.readyTimeout)
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(d.poll):
		}
	}
	return nil
}

func (d *initDaemon) Stop(ctx context.Context) error {
	defer d.forgetNoProc()
	script := d.path(initScript)
	if _, err := os.Stat(script); errors.Is(err, os.ErrNotExist) {
		// Пакета нет — останавливать нечем; работающий без скрипта демон не наш.
		if d.Running(ctx) {
			return ErrForeignDaemon
		}
		return nil
	}
	if out, err := d.run(ctx, script, "stop"); err != nil {
		if s := strings.TrimSpace(string(out)); s != "" {
			return fmt.Errorf("%s stop: %w (%s)", script, err, s)
		}
		return fmt.Errorf("%s stop: %w", script, err)
	}
	if d.ready(ctx) {
		return fmt.Errorf("%s отвечает после stop", d.path(SocketPath))
	}
	return nil
}

// Running — сокет отвечает или есть процесс демона.
func (d *initDaemon) Running(ctx context.Context) bool {
	return d.ready(ctx) || d.processAlive()
}

// ready — сокет принимает соединение (то же, что ready() в S99firc).
func (d *initDaemon) ready(ctx context.Context) bool {
	dialer := net.Dialer{Timeout: dialTimeout}
	c, err := dialer.DialContext(ctx, "unix", d.path(SocketPath))
	if err != nil {
		return false
	}
	c.Close()
	return true
}

// processAlive сверяет argv[0]: имя демона встречается и в аргументах logger
// и самого скрипта. Ответ «нет» запоминается на procCacheTTL.
func (d *initDaemon) processAlive() bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	if time.Now().Before(d.noProcUntil) {
		return false
	}
	if d.scanProc() {
		return true
	}
	d.noProcUntil = time.Now().Add(procCacheTTL)
	return false
}

func (d *initDaemon) scanProc() bool {
	cmdlines, _ := filepath.Glob(d.path("/proc/[0-9]*/cmdline"))
	for _, p := range cmdlines {
		raw, err := os.ReadFile(p)
		if err != nil || len(raw) == 0 {
			continue
		}
		argv0, _, _ := strings.Cut(string(raw), "\x00")
		if filepath.Base(argv0) == daemonName {
			return true
		}
	}
	return false
}
