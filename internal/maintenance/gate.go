// Package maintenance coordinates package changes with daemon lifetime.
package maintenance

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"sync"
)

var Busy = errors.New("maintenance busy: restore or restart in progress")

type Gate struct {
	mu                       sync.Mutex
	closed, restore, partial bool
	dir                      string
	jobs                     map[*job]context.CancelFunc
	wg                       sync.WaitGroup
	once                     sync.Once
	hooks                    []func()
}
type job struct {
	gate      *Gate
	committed bool
	local     int
}
type key struct{}

// Default is configured once, before starting workers.
var Default *Gate

func Configure(dir string) { Default = &Gate{dir: dir} }
func (g *Gate) OnDrain(fn func()) {
	if g == nil {
		return
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	g.hooks = append(g.hooks, fn)
}
func (g *Gate) Begin(ctx context.Context, shared bool) (context.Context, func(), error) {
	if g == nil {
		return ctx, func() {}, nil
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.closed || g.restore || g.partial {
		return ctx, nil, Busy
	}
	var guard *os.File
	if shared && g.dir != "" {
		var e error
		guard, e = sharedLock(g.dir)
		if e != nil {
			return ctx, nil, e
		}
	}
	if g.jobs == nil {
		g.jobs = make(map[*job]context.CancelFunc)
	}
	j := &job{gate: g}
	ctx, cancel := context.WithCancel(ctx)
	g.jobs[j] = cancel
	g.wg.Add(1)
	return context.WithValue(ctx, key{}, j), sync.OnceFunc(func() {
		cancel()
		if guard != nil {
			guard.Close()
		}
		g.mu.Lock()
		delete(g.jobs, j)
		g.mu.Unlock()
		g.wg.Done()
	}), nil
}

// Commit linearizes the transition to bounded, non-interruptible local work.
func Commit(ctx context.Context) error {
	j, _ := ctx.Value(key{}).(*job)
	if j == nil {
		return ctx.Err()
	}
	g := j.gate
	g.mu.Lock()
	defer g.mu.Unlock()
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if !j.committed && g.closed {
		return context.Canceled
	}
	j.committed = true
	return nil
}

// Local protects a bounded journal transition without extending that protection
// to the next download. A drain racing the transition must still stop the job.
func Local(ctx context.Context, write func() error) error {
	j, _ := ctx.Value(key{}).(*job)
	if j == nil {
		if err := ctx.Err(); err != nil {
			return err
		}
		return write()
	}
	g := j.gate
	g.mu.Lock()
	if err := ctx.Err(); err != nil {
		g.mu.Unlock()
		return err
	}
	if g.closed && !j.committed && j.local == 0 {
		g.mu.Unlock()
		return context.Canceled
	}
	j.local++
	g.mu.Unlock()
	defer func() {
		g.mu.Lock()
		j.local--
		cancel := g.jobs[j]
		stop := g.closed && !j.committed && j.local == 0
		g.mu.Unlock()
		if stop && cancel != nil {
			cancel()
		}
	}()
	return write()
}

func (g *Gate) Restore() (func(bool, bool), error) {
	if g == nil {
		return func(bool, bool) {}, nil
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.closed || g.restore || len(g.jobs) > 0 {
		return nil, Busy
	}
	g.restore = true
	g.wg.Add(1)
	return func(success, partial bool) {
		g.mu.Lock()
		g.restore = false
		g.partial = partial
		g.closed = g.closed || success
		g.mu.Unlock()
		g.wg.Done()
	}, nil
}
func (g *Gate) Seal() {
	if g == nil {
		return
	}
	g.mu.Lock()
	g.closed = true
	var stops []context.CancelFunc
	for j, stop := range g.jobs {
		if !j.committed && j.local == 0 {
			stops = append(stops, stop)
		}
	}
	g.mu.Unlock()
	for _, stop := range stops {
		stop()
	}
}
func (g *Gate) Drain() {
	if g == nil {
		return
	}
	g.Seal()
	g.once.Do(func() {
		g.mu.Lock()
		hooks := append([]func(){}, g.hooks...)
		g.mu.Unlock()
		for _, fn := range hooks {
			fn()
		}
		g.wg.Wait()
	})
}

// InstallerGuard is a stable inode separate from the restore/update lock.
// It identifies the detached owner even when opkg outlives its shell.
func InstallerGuard(dir string) string { return filepath.Clean(dir) + ".installer.tmp" }

// ExclusiveOwner probes without competing with other shared package jobs.
func ExclusiveOwner(dir string) bool {
	f, e := sharedLock(dir)
	if f != nil {
		_ = f.Close()
	}
	return errors.Is(e, Busy)
}
