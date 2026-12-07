package fircmigrate

import (
	"context"
	"errors"
	"sync"
	"sync/atomic"
	"time"
)

// backoffLadder — интервалы повтора (спека п. 7.1), дальше последний без предела.
var backoffLadder = []time.Duration{time.Minute, 2 * time.Minute, 5 * time.Minute, 15 * time.Minute, 30 * time.Minute}

// Backoff — ожидание после attempt-й подряд неудачи.
func Backoff(attempt int) time.Duration {
	i := min(max(attempt, 1), len(backoffLadder)) - 1
	return backoffLadder[i]
}

// Auto — фоновая задача переезда: одна на процесс.
type Auto struct {
	r        *Runner
	isLegacy func() (bool, error)
	after    func(time.Duration) <-chan time.Time

	kick chan struct{}
	// mu — выход цикла и TryKick атомарны друг относительно друга.
	mu      sync.Mutex
	looping atomic.Bool
	// userStarted — нажата «Перенести настройки» (legacy по одним файлам).
	userStarted atomic.Bool
	running     atomic.Bool
}

// NewAuto: isLegacy — стоит прежний рантайм; ошибка — состояние не прочитано.
// onChange зовётся после каждой записи журнала (смена фазы, неудача, время
// следующей попытки).
func NewAuto(r *Runner, isLegacy func() (bool, error), after func(time.Duration) <-chan time.Time, onChange func()) *Auto {
	r.notify = onChange
	return &Auto{r: r, isLegacy: isLegacy, after: after, kick: make(chan struct{}, 1)}
}

// Loop — один цикл одновременно: вызов при идущем сразу возвращается; после
// выхода цикл можно запустить снова («Повторить» после снятия пакета).
// Переезд идёт, пока состояние legacy или журнал незакончен; выход — после
// done или по отмене ctx.
func (a *Auto) Loop(ctx context.Context) {
	if !a.looping.CompareAndSwap(false, true) {
		return
	}
	// Сбой verify до перезапуска панели сам не повторяется.
	j := a.r.Journal()
	manual := j.Phase == PhaseVerify && j.Error != ""
	for {
		a.pass(ctx, manual)
		if a.leave(ctx) {
			return
		}
		manual = false // пинок у выхода — это «Повторить»
	}
}

// leave — выход цикла, атомарный с TryKick: пинок, принятый до выхода, даёт
// ещё один проход, а после выхода TryKick отвечает false.
func (a *Auto) leave(ctx context.Context) bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	if ctx.Err() == nil {
		select {
		case <-a.kick:
			return false
		default:
		}
	}
	a.looping.Store(false)
	return true
}

// pass — проход цикла до выхода: done, «переезжать нечего» или отмена ctx.
func (a *Auto) pass(ctx context.Context, manual bool) {
	detectFails := 0
	for {
		if manual {
			select {
			case <-a.kick:
			case <-ctx.Done():
				return
			}
		}
		if !a.r.Unfinished() {
			legacy, err := a.isLegacy()
			if err != nil {
				// Состояние не прочитано — не «переезжать нечего»: повтор по лестнице.
				detectFails++
				if !a.wait(ctx, Backoff(detectFails)) {
					return
				}
				continue
			}
			if !legacy {
				// Переносить нечего — нажатие «Перенести настройки» тоже снято:
				// вернувшиеся файлы снова ждут кнопки (Н6-4).
				a.userStarted.Store(false)
				a.r.forgetUnstarted()
				return
			}
		}
		detectFails = 0
		err := a.attempt(ctx)
		if err == nil || ctx.Err() != nil {
			return
		}
		var wk waitKickError
		if manual = errors.As(err, &wk); manual {
			a.drainKick() // нажатое во время попытки не повторяет этот сбой
			continue
		}
		// Время следующей попытки записал fail той же записью, что и причину.
		if !a.wait(ctx, Backoff(a.r.Journal().Attempts)) {
			return
		}
	}
}

// wait — ожидание повтора или Kick; false — ctx отменён.
func (a *Auto) wait(ctx context.Context, d time.Duration) bool {
	select {
	case <-a.after(d):
	case <-a.kick:
	case <-ctx.Done():
		return false
	}
	return true
}

func (a *Auto) attempt(ctx context.Context) error {
	a.drainKick()
	a.setRunning(true)
	defer a.setRunning(false)
	return a.r.Attempt(ctx)
}

// setRunning — «идёт шаг» тоже состояние вкладки: начало и конец попытки
// уведомляют, иначе сбой без записи журнала после него (plan, verify) или done
// оставили бы running:true до следующей смены.
func (a *Auto) setRunning(on bool) {
	a.running.Store(on)
	if a.r.notify != nil {
		a.r.notify()
	}
}

func (a *Auto) drainKick() {
	select {
	case <-a.kick:
	default:
	}
}

// Kick — «Повторить».
func (a *Auto) Kick() {
	select {
	case a.kick <- struct{}{}:
	default:
	}
}

// MarkUserStarted — «Перенести настройки»: переезд legacy по одним файлам
// разрешён (п. 6.1, вариант A).
func (a *Auto) MarkUserStarted() { a.userStarted.Store(true) }

// AwaitsUser — legacy по одним файлам (noRuntime) переезжает только по кнопке:
// её не нажимали и журнал попыток пуст. Записанная фаза — нажатие из прошлого
// запуска панели, переезд продолжается сам.
func (a *Auto) AwaitsUser(noRuntime bool) bool {
	return noRuntime && !a.userStarted.Load() && a.r.Journal().Phase == ""
}

// TryKick — «Повторить»: false — цикла нет, будить некого (запустить заново).
func (a *Auto) TryKick() bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	if !a.looping.Load() {
		return false
	}
	a.Kick()
	return true
}

// Running — идёт попытка сейчас.
func (a *Auto) Running() bool { return a.running.Load() }
