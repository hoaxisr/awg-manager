package fircmigrate

import (
	"context"
	"errors"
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
	isLegacy func() bool
	after    func(time.Duration) <-chan time.Time

	kick    chan struct{}
	looping atomic.Bool
	running atomic.Bool
}

// NewAuto: onChange зовётся после каждой записи журнала (смена фазы, неудача,
// время следующей попытки).
func NewAuto(r *Runner, isLegacy func() bool, after func(time.Duration) <-chan time.Time, onChange func()) *Auto {
	r.notify = onChange
	return &Auto{r: r, isLegacy: isLegacy, after: after, kick: make(chan struct{}, 1)}
}

// Loop запускается один раз на процесс; второй вызов сразу возвращается.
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
		if manual {
			select {
			case <-a.kick:
			case <-ctx.Done():
				return
			}
		}
		if !a.isLegacy() && !a.r.Unfinished() {
			return
		}
		err := a.attempt(ctx)
		if err == nil || ctx.Err() != nil {
			return
		}
		var wk waitKickError
		if manual = errors.As(err, &wk); manual {
			a.drainKick() // нажатое во время попытки не повторяет этот сбой
			continue
		}
		d := Backoff(a.r.Journal().Attempts)
		_ = a.r.update(func(j *Journal) { j.NextAttempt = time.Now().Add(d) })
		select {
		case <-a.after(d):
		case <-a.kick:
		case <-ctx.Done():
			return
		}
	}
}

func (a *Auto) attempt(ctx context.Context) error {
	a.drainKick()
	a.running.Store(true)
	defer a.running.Store(false)
	return a.r.Attempt(ctx)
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

// Running — идёт попытка сейчас.
func (a *Auto) Running() bool { return a.running.Load() }
