package fircpkg

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// rollbackTimeout — сколько даётся на откат неудачного включения.
const rollbackTimeout = 30 * time.Second

var (
	// ErrSingboxActive — sing-box работает: AWGM Route рядом с ним не запускается.
	ErrSingboxActive = errors.New("firc: sing-box is active")
	// ErrNotSelected — действие требует включённого AWGM Route.
	ErrNotSelected = errors.New("firc: AWGM Route is not enabled")
	// ErrBusy — идёт другая операция с пакетом firc.
	ErrBusy = errors.New("firc: package operation in progress")

	errNoConflict = errors.New("firc: no conflict with sing-box to resolve")
)

// ErrNotReady — пакет firc в состоянии, где действие недоступно.
type ErrNotReady struct{ Info Info }

func (e ErrNotReady) Error() string {
	if e.Info.Reason != "" {
		return fmt.Sprintf("firc: package is %s: %s", e.Info.State, e.Info.Reason)
	}
	return fmt.Sprintf("firc: package is %s", e.Info.State)
}

// Hooks — связь с sing-box и настройками панели (cmd/awg-manager/wiring_firc.go).
type Hooks struct {
	ChoiceRevision   func() (uint64, error)
	CommitChoice     func(ctx context.Context, id string, revision uint64, expectedEngine string) error
	CommitAdoption   func(context.Context, string) error
	OwnsAdoption     func(string) bool
	GetCurrentEngine func(context.Context) (string, error)
	CommitSettings   func(context.Context, string) error
	StopEngine       func(context.Context, string) error
	SingboxBusy      func(context.Context) bool
	ReleaseSingbox   func(context.Context) error
	// ParkForStartup — стартовая парковка sing-box при включённом AWGM Route
	// (parkSingboxForFirc): свои ошибки пишет в журнал сам.
	ParkForStartup func(context.Context) error
}

// ConflictMarkPath — признак неснятого конфликта с sing-box (п. 6.5): он
// переживает перезагрузку. S99awg-manager стартует раньше S99firc, и без
// признака ещё не поднятый fircd выглядел бы выключенным (строка 2 п. 6.5).
const ConflictMarkPath = "/opt/etc/firc/.awgm-conflict"

// Engine включает и выключает AWGM Route на пакете firc.
type Engine struct {
	det *Detector
	d   Daemon
	h   Hooks

	mu       sync.Mutex // общий с операциями пакета; только TryLock
	conflict atomic.Bool
}

func NewEngine(det *Detector, d Daemon, h Hooks) *Engine {
	return &Engine{det: det, d: d, h: h}
}

// TryLock берёт общий лок без ожидания. Лок нерекурсивен.
func (e *Engine) TryLock() (unlock func(), ok bool) {
	if !e.mu.TryLock() {
		return nil, false
	}
	return e.mu.Unlock, true
}

// Conflict — на старте найден работающий firc рядом с занятым sing-box;
// снимается Resolve, Enable или Disable.
func (e *Engine) Conflict() bool { return e.conflict.Load() }

func (e *Engine) conflictMark() string { return filepath.Join(e.det.root, ConflictMarkPath) }

// markConflict — конфликт в памяти и на диске. Признак уже стоит — не
// переписывается (флеш); новый синкается с каталогом: он нужен через перезагрузку.
func (e *Engine) markConflict() error {
	e.conflict.Store(true)
	p := e.conflictMark()
	if _, err := os.Lstat(p); err == nil {
		return nil
	}
	dir := filepath.Dir(p)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	if err := os.WriteFile(p, nil, 0o644); err != nil {
		return err
	}
	d, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer d.Close()
	return d.Sync()
}

// clearConflict снимает конфликт. Признак не удалился — не ошибка действия:
// его читает только Startup при выбранном sing-box, остановленном демоне без
// метки и занятом sing-box, а тогда выбор из двух снова снимает его.
func (e *Engine) clearConflict() {
	e.conflict.Store(false)
	_ = os.Remove(e.conflictMark())
}

// Selected — AWGM Route включён (routingEngine == firc).
func (e *Engine) Selected(ctx context.Context) bool {
	engine, err := e.currentEngine(ctx)
	return err == nil && engine == "firc"
}

func (e *Engine) currentEngine(ctx context.Context) (string, error) {
	raw, err := e.h.GetCurrentEngine(ctx)
	if err != nil {
		return "", fmt.Errorf("determine current routing engine: %w", err)
	}
	return NormalizeEngine(raw)
}

// NormalizeEngine applies the same legacy spelling rules when reading and committing a choice.
func NormalizeEngine(raw string) (string, error) {
	// Пустое значение — settings.json старше выбора движка.
	norm := strings.ToLower(strings.TrimSpace(raw))
	switch norm {
	case "":
		return "sing-box", nil
	case "singbox":
		return "sing-box", nil
	case "firc", "sing-box", "mihomo":
		return norm, nil
	}
	return "", fmt.Errorf("routing engine %q is unsupported (must be sing-box or firc)", raw)
}

// requireState — состояние пакета одно из allowed.
func (e *Engine) requireState(allowed ...State) error {
	info, err := e.det.Detect()
	if err != nil {
		return err
	}
	for _, s := range allowed {
		if info.State == s {
			return nil
		}
	}
	return ErrNotReady{Info: info}
}

// Enable включает AWGM Route: паркует sing-box, запускает демон (он сам
// снимает метку) и фиксирует выбор. При работающем sing-box отказывает, ничего
// не меняя. Сбой после парковки sing-box откатывается в выключенное состояние.
func (e *Engine) Enable(ctx context.Context) error {
	unlock, ok := e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()

	if err := e.requireState(StateReady); err != nil {
		return err
	}
	engine, err := e.currentEngine(ctx)
	if err != nil {
		return err
	}
	if engine != "firc" && e.h.SingboxBusy(ctx) {
		return ErrSingboxActive
	}

	// Уже включён (перезапуск упавшего демона): сбой его не выключает.
	wasEnabled := engine == "firc"
	err = func() error {
		// sing-box не работает, но от него могли остаться правила, ProxyN и
		// право на автозапуск — всё это снимается до старта.
		if err := e.h.StopEngine(ctx, "sing-box"); err != nil {
			return fmt.Errorf("park sing-box: %w", err)
		}
		if err := e.d.Start(ctx); err != nil {
			return err
		}
		if err := e.h.CommitSettings(ctx, "firc"); err != nil {
			return fmt.Errorf("commit routing engine: %w", err)
		}
		return nil
	}()
	if err == nil {
		e.clearConflict()
		return nil
	}
	if wasEnabled {
		return err
	}
	// Откат не должен зависеть от отменённого запроса.
	rbCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), rollbackTimeout)
	defer cancel()
	rbErr := e.disable(rbCtx, true)
	if rbErr != nil {
		// Откат не доделан: оставляем AWGM Route включённым — тогда в панели
		// есть «Стоп», а sing-box не заблокирован без способа это снять.
		if cerr := e.h.CommitSettings(rbCtx, "firc"); cerr != nil {
			rbErr = errors.Join(rbErr, fmt.Errorf("commit routing engine: %w", cerr))
		}
		// Откат мог успеть отпустить sing-box — при включённом AWGM Route
		// он обязан оставаться заблокированным.
		if perr := e.h.StopEngine(rbCtx, "sing-box"); perr != nil {
			rbErr = errors.Join(rbErr, fmt.Errorf("park sing-box: %w", perr))
		}
	}
	return errors.Join(err, rbErr)
}

// Disable выключает AWGM Route: останавливает демон, ставит метку и отпускает
// sing-box, не запуская его. Разрешён в любом состоянии пакета: иначе при
// включённом AWGM Route sing-box не разблокировать.
func (e *Engine) Disable(ctx context.Context) error {
	unlock, ok := e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()

	engine, err := e.currentEngine(ctx)
	if err != nil {
		return err
	}
	if err := e.disable(ctx, engine == "firc"); err != nil {
		return err
	}
	e.clearConflict()
	return nil
}

// disable: release=false — выбран sing-box, и останавливается только лишний
// демон. Метка ставится после остановки: работающий демон она не гасит, а
// сбой остановки оставляет AWGM Route включённым, с «Стоп» в панели.
func (e *Engine) disable(ctx context.Context, release bool) error {
	if err := e.d.Stop(ctx); err != nil {
		return err
	}
	if err := e.d.SetAutostart(false); err != nil {
		return err
	}
	if !release {
		if e.h.ChoiceRevision != nil {
			return e.h.CommitSettings(ctx, "sing-box")
		}
		return nil
	}
	if err := e.h.ReleaseSingbox(ctx); err != nil {
		return fmt.Errorf("release sing-box: %w", err)
	}
	if err := e.h.CommitSettings(ctx, "sing-box"); err != nil {
		return fmt.Errorf("commit routing engine: %w", err)
	}
	return nil
}

// Restart перезапускает демон включённого AWGM Route — работающий или упавший.
// Сбой AWGM Route не выключает.
func (e *Engine) Restart(ctx context.Context) error {
	unlock, ok := e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()

	if err := e.requireState(StateReady); err != nil {
		return err
	}
	engine, err := e.currentEngine(ctx)
	if err != nil {
		return err
	}
	if engine != "firc" {
		return ErrNotSelected
	}
	if err := e.h.StopEngine(ctx, "sing-box"); err != nil {
		return fmt.Errorf("park sing-box: %w", err)
	}
	if e.d.Running(ctx) {
		if err := e.d.Stop(ctx); err != nil {
			return fmt.Errorf("stop fircd: %w", err)
		}
	}
	return e.d.Start(ctx)
}

// Startup — сверка на старте панели (completeFircStartup и п. 6.5 спеки).
// Вне ready демон не трогается. При включённом AWGM Route: в absent пакета нет —
// возврат на sing-box; в unsupported («Стоп» доступен) только паркуется sing-box.
func (e *Engine) Startup(ctx context.Context) error {
	return e.startup(ctx, nil)
}

// Startup preserves an unfinished package transition across daemon restarts.
func (m *Manager) Startup(ctx context.Context) error {
	return m.e.startup(ctx, m)
}

func (e *Engine) startup(ctx context.Context, manager *Manager) error {
	unlock, ok := e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()

	engine, err := e.currentEngine(ctx)
	if err != nil {
		return err
	}
	// Inspect the journal under the same lock as settings and package changes.
	if manager != nil {
		if r, readErr := manager.pending(); r != nil || readErr != nil {
			if engine == "firc" {
				return errors.Join(readErr, e.h.ParkForStartup(ctx))
			}
			return readErr
		}
	}
	info, derr := e.det.Detect()
	if derr == nil && info.State == StateAbsent && engine == "firc" {
		if err := e.h.ReleaseSingbox(ctx); err != nil {
			return fmt.Errorf("release sing-box: %w", err)
		}
		if err := e.h.CommitSettings(ctx, "sing-box"); err != nil {
			return fmt.Errorf("commit routing engine: %w", err)
		}
		return nil
	}
	if derr != nil || info.State != StateReady {
		if engine == "firc" {
			return errors.Join(derr, e.h.ParkForStartup(ctx))
		}
		return derr
	}

	if engine == "firc" {
		if !e.d.Autostart() {
			// Выбран, но остановлен (так оставляли прежние версии): это
			// «выключен». sing-box при этом сам не стартует.
			return e.disable(ctx, true)
		}
		// Сбой парковки запуск не отменяет — как в completeFircStartup.
		perr := e.h.ParkForStartup(ctx)
		if e.d.Running(ctx) {
			return perr
		}
		return errors.Join(perr, e.d.Start(ctx))
	}

	if !e.d.Running(ctx) {
		// Выключен: метка, иначе после перезагрузки rc.unslung поднимет
		// fircd рядом с sing-box. Уже стоит — не переписываем (флеш).
		if !e.d.Autostart() {
			return nil
		}
		// Неснятый конфликт и метки нет: fircd поднимет rc.unslung (S99firc
		// позже нас) — тот же конфликт, что при уже поднятом.
		if _, err := os.Stat(e.conflictMark()); err == nil && e.h.SingboxBusy(ctx) {
			e.conflict.Store(true)
			return nil
		}
		e.clearConflict()
		return e.d.SetAutostart(false)
	}
	// Работающий firc при выбранном sing-box (поставлен мимо панели).
	return e.adoptRunning(ctx)
}

// adoptRunning — работающий firc при выбранном sing-box (п. 6.5): sing-box
// занят — конфликт, ничего не останавливается; свободен — firc принимается.
// Лок держит вызывающий.
func (e *Engine) adoptRunning(ctx context.Context) error {
	if e.h.SingboxBusy(ctx) {
		return e.markConflict()
	}
	e.clearConflict()
	// sing-box свободен — принимаем firc. Выбор фиксируется первым: сбой
	// записи ничего не меняет.
	if err := e.h.CommitSettings(ctx, "firc"); err != nil {
		return fmt.Errorf("commit routing engine: %w", err)
	}
	return errors.Join(e.h.ParkForStartup(ctx), e.d.SetAutostart(true))
}

// Resolve снимает стартовый конфликт: keep "firc" останавливает sing-box и
// включает AWGM Route, "sing-box" останавливает демон и ставит метку.
func (e *Engine) Resolve(ctx context.Context, keep string) error {
	unlock, ok := e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()

	if !e.conflict.Load() {
		return errNoConflict
	}
	switch keep {
	case "firc":
		if err := e.h.StopEngine(ctx, "sing-box"); err != nil {
			return fmt.Errorf("stop sing-box: %w", err)
		}
		if err := e.d.SetAutostart(true); err != nil {
			return err
		}
		if err := e.h.CommitSettings(ctx, "firc"); err != nil {
			return fmt.Errorf("commit routing engine: %w", err)
		}
		// Демон мог упасть, пока висел выбор.
		if !e.d.Running(ctx) {
			if err := e.d.Start(ctx); err != nil {
				return err
			}
		}
	case "sing-box":
		if err := e.disable(ctx, false); err != nil {
			return err
		}
	default:
		return fmt.Errorf("firc: unknown engine to keep %q", keep)
	}
	e.clearConflict()
	return nil
}
