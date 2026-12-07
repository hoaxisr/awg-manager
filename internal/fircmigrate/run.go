package fircmigrate

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Шаги за точкой невозврата идут на ctx, отвязанном от попытки: останов панели
// посреди opkg remove/install не должен обрывать opkg. Срок — свой у каждого шага.
const (
	stepTimeout    = 10 * time.Minute // opkg и запуск демона
	releaseTimeout = 2 * time.Minute  // DisableAndRelease после сбоя
)

// detached — ctx шага за точкой невозврата.
func detached(ctx context.Context, d time.Duration) (context.Context, context.CancelFunc) {
	return context.WithTimeout(context.WithoutCancel(ctx), d)
}

var errBusy = errors.New("идёт операция с пакетом firc")

// waitKickError — сбой, после которого переезд сам не повторяется: битый файл
// в plan, демон не принял конфигурацию в verify. Нужен человек и «Повторить».
type waitKickError struct{ err error }

func (e waitKickError) Error() string { return e.err.Error() }
func (e waitKickError) Unwrap() error { return e.err }

// Runner — шаги переезда с журналом (спека п. 7.1). Попытки идут по одной.
type Runner struct {
	d      Deps
	notify func() // onChange Auto: после каждой записи журнала
	// writeJournal — запись файла журнала (storage.AtomicWritePerm; тесты считают записи).
	writeJournal func(path string, data []byte, perm os.FileMode) error

	attempt sync.Mutex

	mu sync.Mutex
	j  Journal
	// План для вкладки и снимок файлов, по которому он посчитан.
	planKey string
	plan    *Report
}

// NewRunner читает журнал. Нечитаемый журнал — как отсутствующий: после
// cutover прежнего пакета нет и переезд с начала не стартует, а до cutover
// начать заново безопасно.
func NewRunner(d Deps) *Runner {
	r := &Runner{d: d, writeJournal: storage.AtomicWritePerm}
	if b, err := os.ReadFile(d.JournalPath); err == nil {
		if json.Unmarshal(b, &r.j) != nil {
			r.j = Journal{}
		}
	}
	return r
}

func (r *Runner) Journal() Journal {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.j
}

// Unfinished — в журнале фаза от cutover до verify.
func (r *Runner) Unfinished() bool { return unfinished(r.Journal().Phase) }

func unfinished(p Phase) bool {
	return p == PhaseCutover || p == PhaseInstall || p == PhaseVerify
}

// forgetUnstarted сбрасывает журнал с фазой до cutover: прежнего рантайма уже
// нет (firc поставлен руками, восстановлен бэкап), переезжать нечего, а такой
// журнал держал бы вкладку в «переезде». Копия прерванной попытки уходит
// вместе с ним (в ней hwid и подписки); не удалилась — журнал остаётся со
// ссылкой на неё, следующий старт повторит. Не удалился файл журнала — в памяти
// он всё равно пуст, статус фазу до cutover вне legacy не показывает.
func (r *Runner) forgetUnstarted() {
	j := r.Journal()
	if !j.Phase.BeforeCutover() {
		return
	}
	if j.Stamp != "" && r.d.Steps.DropCopy(j.Stamp) != nil {
		return
	}
	r.mu.Lock()
	r.j = Journal{}
	_ = os.Remove(r.d.JournalPath)
	r.mu.Unlock()
	if r.notify != nil {
		r.notify()
	}
}

// update меняет журнал и пишет его атомарно; память меняется и при сбое
// записи, чтобы вкладка видела причину.
func (r *Runner) update(f func(j *Journal)) error {
	r.mu.Lock()
	f(&r.j)
	b, err := json.MarshalIndent(r.j, "", "  ")
	if err == nil {
		err = r.writeJournal(r.d.JournalPath, b, storage.SecretFilePermission)
	}
	r.mu.Unlock()
	if r.notify != nil {
		r.notify()
	}
	if err != nil {
		return fmt.Errorf("журнал переезда: %w", err)
	}
	return nil
}

// start — журнал перед фазой. Повтор той же фазы (лестница) пишет только в
// память: для возобновления важна фаза, а она на диске уже та; причину и время
// попытки вкладка видит из памяти (флеш).
func (r *Runner) start(p Phase) error {
	set := func(j *Journal) { j.Phase, j.Error, j.NextAttempt = p, "", time.Time{} }
	r.mu.Lock()
	same := r.j.Phase == p
	if same {
		set(&r.j)
	}
	r.mu.Unlock()
	if !same {
		return r.update(set)
	}
	if r.notify != nil {
		r.notify()
	}
	return nil
}

// fail записывает неудачу фазы и возвращает её. Время следующей попытки по
// лестнице пишется той же записью; у сбоя, ждущего «Повторить», его нет.
func (r *Runner) fail(p Phase, err error) error {
	werr := r.update(func(j *Journal) {
		j.Phase, j.Error, j.NextAttempt = p, err.Error(), time.Time{}
		j.Attempts++
		if !errors.As(err, new(waitKickError)) {
			j.NextAttempt = time.Now().Add(Backoff(j.Attempts))
		}
	})
	return errors.Join(err, werr)
}

// failAfter — неудача за точкой невозврата: AWGM Route выключен, sing-box отпущен.
func (r *Runner) failAfter(ctx context.Context, p Phase, err error) error {
	rctx, cancel := detached(ctx, releaseTimeout)
	defer cancel()
	return r.fail(p, errors.Join(err, r.d.Steps.DisableAndRelease(rctx)))
}

// Plan — что перенесётся и что пропадёт, по живой конфигурации.
func (r *Runner) Plan() (Report, error) {
	_, rep, err := r.convert(r.d.LiveDir)
	return rep, err
}

// PlanCached — Plan для статуса: пересчёт, только когда меняется время или
// размер одного из файлов прежнего рантайма. Серверы NDMS, нужные отчёту,
// входят в тот же снимок. Неудача не запоминается.
func (r *Runner) PlanCached() (Report, error) {
	key := liveFilesKey(r.d.LiveDir)
	r.mu.Lock()
	if r.plan != nil && r.planKey == key {
		rep := *r.plan
		r.mu.Unlock()
		return rep, nil
	}
	r.mu.Unlock()
	rep, err := r.Plan()
	if err != nil {
		return rep, err
	}
	r.mu.Lock()
	r.planKey, r.plan = key, &rep
	r.mu.Unlock()
	return rep, nil
}

// liveFilesKey — время и размер файлов, которые читает ReadLegacy.
func liveFilesKey(dir string) string {
	var b strings.Builder
	for _, name := range legacyConfigFiles {
		if fi, err := os.Stat(filepath.Join(dir, name)); err == nil {
			fmt.Fprintf(&b, "%s:%d:%d;", name, fi.ModTime().UnixNano(), fi.Size())
		} else {
			fmt.Fprintf(&b, "%s:-;", name)
		}
	}
	return b.String()
}

func (r *Runner) convert(dir string) (Converted, Report, error) {
	leg, err := r.d.Read(dir)
	if err != nil {
		return Converted{}, Report{}, err
	}
	return Convert(leg)
}

// Attempt — одна попытка: с начала или с фазы журнала.
func (r *Runner) Attempt(ctx context.Context) error {
	r.attempt.Lock()
	defer r.attempt.Unlock()
	if unfinished(r.Journal().Phase) {
		return r.resume(ctx)
	}
	return r.fresh(ctx)
}

// fresh: plan и fetch без лока, от copy — под локом ядра до конца попытки.
func (r *Runner) fresh(ctx context.Context) error {
	r.mu.Lock()
	if r.j.Phase == PhaseDone {
		// Новый переезд. Штамп копии прежнего остаётся, пока она есть: её
		// удалит шаг copy, как копию прерванной попытки.
		stamp := r.j.Stamp
		if r.j.CopyDeleted {
			stamp = ""
		}
		r.j = Journal{Stamp: stamp}
	}
	r.mu.Unlock()

	rep, err := r.Plan()
	if err != nil {
		return r.fail(PhasePlan, waitKickError{err})
	}

	if err := r.start(PhaseFetch); err != nil {
		return err
	}
	version, pkgPath, err := r.d.Steps.Fetch(ctx)
	if err != nil {
		return r.fail(PhaseFetch, err)
	}
	if min, ok := r.d.Supported(version); !ok {
		return r.fail(PhaseFetch, fmt.Errorf("в репозитории версия firc %s, нужна %s и новее", version, min))
	}
	if err := r.update(func(j *Journal) { j.Version, j.PkgPath = version, pkgPath }); err != nil {
		return err
	}

	unlock, ok := r.d.TryLock()
	if !ok {
		return r.fail(PhaseCopy, errBusy)
	}
	defer unlock()

	wasEnabled := r.d.WasEnabled()
	// Копия прерванной попытки: недоделана, повтор начинает новую.
	if old := r.Journal().Stamp; old != "" {
		if err := r.d.Steps.DropCopy(old); err != nil {
			return r.fail(PhaseCopy, err)
		}
		if err := r.update(func(j *Journal) { j.Stamp = "" }); err != nil {
			return err
		}
	}
	stamp := time.Now().UTC().Format("20060102T150405Z")
	if err := r.update(func(j *Journal) {
		j.Phase, j.Error, j.NextAttempt = PhaseCopy, "", time.Time{}
		j.Stamp, j.WasEnabled, j.Report = stamp, wasEnabled, &rep
	}); err != nil {
		return err
	}
	conv, err := r.copy(ctx, stamp, Manifest{Version: version, WasEnabled: wasEnabled, Report: rep})
	if err != nil {
		derr := r.d.Steps.DropCopy(stamp)
		werr := r.update(func(j *Journal) {
			if derr == nil {
				j.Stamp = ""
			}
		})
		return errors.Join(r.fail(PhaseCopy, errors.Join(err, derr)), werr)
	}
	return r.tail(ctx, PhaseCutover, conv)
}

// copy снимает копию и считает конвертацию уже из неё.
func (r *Runner) copy(ctx context.Context, stamp string, m Manifest) (Converted, error) {
	if err := r.d.Steps.Copy(ctx, stamp, m); err != nil {
		return Converted{}, err
	}
	conv, _, err := r.convert(r.d.CopyDir(stamp))
	return conv, err
}

// resume — с фазы журнала за точкой невозврата; конфигурация — из копии.
func (r *Runner) resume(ctx context.Context) error {
	j := r.Journal()
	unlock, ok := r.d.TryLock()
	if !ok {
		return r.fail(j.Phase, errBusy)
	}
	defer unlock()
	conv, _, err := r.convert(r.d.CopyDir(j.Stamp))
	if err != nil {
		return r.failAfter(ctx, j.Phase, err)
	}
	return r.tail(ctx, j.Phase, conv)
}

// tail — cutover → install → (wasEnabled: enable) → (enabled: verify) → done.
// Лок держит вызывающий.
func (r *Runner) tail(ctx context.Context, from Phase, conv Converted) error {
	j := r.Journal()
	step := func(f func(context.Context) error) error {
		sctx, cancel := detached(ctx, stepTimeout)
		defer cancel()
		return f(sctx)
	}
	if from == PhaseCutover {
		// Лестница после точки невозврата начинается заново — только при первом
		// входе из copy: повтор упавшего cutover её продолжает.
		if err := r.update(func(j *Journal) {
			if j.Phase != PhaseCutover {
				j.Attempts = 0
			}
			j.Phase, j.Error, j.NextAttempt = PhaseCutover, "", time.Time{}
		}); err != nil {
			return err
		}
		if err := step(func(c context.Context) error { return r.d.Steps.Cutover(c, j.Stamp, conv) }); err != nil {
			return r.failAfter(ctx, PhaseCutover, err)
		}
		from = PhaseInstall
	}
	if from == PhaseInstall {
		if err := r.start(PhaseInstall); err != nil {
			return err
		}
		err := step(func(c context.Context) error { return r.d.Steps.Install(c, j.PkgPath) })
		if errors.Is(err, errPackageUnreadable) {
			// Файл пропал или битый (обрыв питания после fetch): качаем заново.
			err = r.refetch(ctx, step)
			j = r.Journal()
			if err == nil {
				err = step(func(c context.Context) error { return r.d.Steps.Install(c, j.PkgPath) })
			}
		}
		if err != nil {
			return r.failAfter(ctx, PhaseInstall, err)
		}
	}
	if j.WasEnabled {
		if err := r.start(PhaseVerify); err != nil {
			return err
		}
		err := step(func(c context.Context) error {
			enabled, err := r.d.Steps.Enable(c)
			if err == nil && enabled {
				err = r.d.Steps.Verify(c, conv.GroupCount, conv.TunnelCount)
			}
			return err
		})
		if err != nil {
			return r.failAfter(ctx, PhaseVerify, waitKickError{err})
		}
	}
	if err := r.update(func(j *Journal) {
		j.Phase, j.Error, j.NextAttempt, j.Attempts = PhaseDone, "", time.Time{}, 0
	}); err != nil {
		return err
	}
	r.d.Steps.DropPackage(j.PkgPath)
	return nil
}

// refetch — повтор fetch за точкой невозврата: новый путь и версия — в журнал.
func (r *Runner) refetch(ctx context.Context, step func(func(context.Context) error) error) error {
	var version, pkgPath string
	err := step(func(c context.Context) error {
		var err error
		version, pkgPath, err = r.d.Steps.Fetch(c)
		return err
	})
	if err != nil {
		return err
	}
	if min, ok := r.d.Supported(version); !ok {
		return fmt.Errorf("в репозитории версия firc %s, нужна %s и новее", version, min)
	}
	return r.update(func(j *Journal) { j.Version, j.PkgPath = version, pkgPath })
}

// AdoptLeftover — перед установкой пакета firc в absent: прежний рантайм снят
// (прежняя панель сохраняла его конфигурацию), а его файлы лежат. Файловая
// часть cutover — копия, запись конвертации, снятие остатков; отчёт — журналом
// done, его покажет вкладка. Файлов прежнего формата нет — ничего. Лок ядра
// держит вызывающий (Manager.install).
func (r *Runner) AdoptLeftover(ctx context.Context) error {
	r.attempt.Lock()
	defer r.attempt.Unlock()
	old := r.Journal()
	if old.Phase == PhaseAdopt {
		// Прерванная попытка: признак формата по живым файлам уже неверен.
		return r.adopt(ctx, old.Stamp)
	}
	legacy, err := LegacyFormat(r.d.LiveDir)
	if err != nil || !legacy {
		return err
	}
	if unfinished(old.Phase) {
		return errors.New("переезд на пакет firc не закончен: его доведёт сама панель")
	}
	rep, err := r.Plan()
	if err != nil {
		return err
	}
	stamp := time.Now().UTC().Format("20060102T150405Z")
	// До журнала adopt копию никто не помнит: при сбое она удаляется (в ней
	// hwid и ссылки подписок). Копия прежнего журнала теряет ссылку — тоже.
	err = r.d.Steps.Copy(ctx, stamp, Manifest{Report: rep})
	if err == nil {
		_, _, err = r.convert(r.d.CopyDir(stamp))
	}
	if err == nil && old.Stamp != "" && !old.CopyDeleted {
		err = r.d.Steps.DropCopy(old.Stamp)
	}
	if err != nil {
		return errors.Join(err, r.d.Steps.DropCopy(stamp))
	}
	if err := r.update(func(j *Journal) { *j = Journal{Phase: PhaseAdopt, Stamp: stamp, Report: &rep} }); err != nil {
		return err
	}
	return r.adopt(ctx, stamp)
}

// adopt — запись конвертации из копии stamp и журнал done. Повторяема.
func (r *Runner) adopt(ctx context.Context, stamp string) error {
	conv, _, err := r.convert(r.d.CopyDir(stamp))
	if err != nil {
		return err
	}
	if err := r.d.Steps.Adopt(ctx, stamp, conv); err != nil {
		return err
	}
	return r.update(func(j *Journal) { j.Phase = PhaseDone })
}

// Dismiss — только после done; ставит Dismissed.
func (r *Runner) Dismiss() error {
	if r.Journal().Phase != PhaseDone {
		return errors.New("переезд не закончен")
	}
	return r.update(func(j *Journal) { j.Dismissed = true })
}

// DeleteCopy — только после done; Steps.DropCopy(stamp), ставит CopyDeleted.
func (r *Runner) DeleteCopy() error {
	j := r.Journal()
	if j.Phase != PhaseDone {
		return errors.New("переезд не закончен: копия нужна для повтора")
	}
	if j.Stamp == "" {
		return errors.New("копии нет")
	}
	if err := r.d.Steps.DropCopy(j.Stamp); err != nil {
		return err
	}
	return r.update(func(j *Journal) { j.CopyDeleted = true })
}
