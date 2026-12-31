package singbox

import (
	"context"
	"encoding/json"
	"testing"
)

// Правка B, начатая посреди правки A (файл прочитан, но не записан), не
// теряется: A не пишет поверх неё прежний снимок.
func TestUpdateTunnel_ConcurrentEditsBothKept(t *testing.T) {
	op, _ := newCascadeOperator(t, "A", "B")
	ctx := context.Background()
	edited := func(tag, extra string) json.RawMessage {
		return json.RawMessage(tunnelBody("new-"+tag, extra))
	}
	doneB := make(chan error, 1)
	started := false
	op.SetAWGOutbounds(func() (map[string]string, error) {
		if !started {
			started = true
			go func() { doneB <- op.UpdateTunnel(ctx, "B", edited("B", "")) }()
			// Замок свободен — правка B успеет целиком, ждём её; занят — она
			// дождётся конца A.
			if op.migrationMu.TryLock() {
				op.migrationMu.Unlock()
				doneB <- <-doneB
			}
		}
		return map[string]string{"awg-nl": ""}, nil
	})
	if err := op.UpdateTunnel(ctx, "A", edited("A", `"detour":"awg-nl",`)); err != nil {
		t.Fatal(err)
	}
	if err := <-doneB; err != nil {
		t.Fatal(err)
	}
	for _, tag := range []string{"A", "B"} {
		if got := savedOutbound(t, op, tag)["server"]; got != "new-"+tag+".example" {
			t.Errorf("%s: правка потеряна, server = %v", tag, got)
		}
	}
}
