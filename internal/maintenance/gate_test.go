package maintenance

import (
	"context"
	"sync"
	"sync/atomic"
	"testing"
)

func TestDrain(t *testing.T) {
	g := &Gate{dir: t.TempDir()}
	ctx, end, e := g.Begin(context.Background(), true)
	if e != nil {
		t.Fatal(e)
	}
	if _, e = g.Restore(); e == nil {
		t.Fatal("restore overlap")
	}
	local, release, _ := g.Begin(context.Background(), true)
	if e = Commit(local); e != nil {
		t.Fatal(e)
	}
	var calls atomic.Int32
	g.OnDrain(func() { calls.Add(1) })
	var wg sync.WaitGroup
	wg.Go(g.Drain)
	wg.Go(g.Drain)
	<-ctx.Done()
	if local.Err() != nil || Commit(ctx) == nil {
		t.Fatal("wrong cancellation")
	}
	if _, _, e = g.Begin(context.Background(), false); e == nil {
		t.Fatal("late operation")
	}
	end()
	release()
	wg.Wait()
	if calls.Load() != 1 {
		t.Fatal("duplicate shutdown")
	}
}
func TestPartial(t *testing.T) {
	g := &Gate{}
	for _, partial := range []bool{true, false} {
		finish, e := g.Restore()
		if e != nil {
			t.Fatal(e)
		}
		if _, _, e = g.Begin(context.Background(), false); e == nil {
			t.Fatal("operation during restore")
		}
		finish(!partial, partial)
		if _, _, e = g.Begin(context.Background(), true); e == nil {
			t.Fatal("operation after restore")
		}
	}
	g.Drain()
}

func TestSealDuringJournalTransition(t *testing.T) {
	for _, committed := range []bool{false, true} {
		g := &Gate{}
		ctx, leave, err := g.Begin(context.Background(), false)
		if err != nil {
			t.Fatal(err)
		}
		if committed {
			if e := Commit(ctx); e != nil {
				t.Fatal(e)
			}
		}
		err = Local(ctx, func() error {
			g.Seal()
			return ctx.Err()
		})
		if err != nil || (ctx.Err() == nil) != committed {
			t.Fatal(committed, err, ctx.Err())
		}
		leave()
		g.Drain()
	}
}
