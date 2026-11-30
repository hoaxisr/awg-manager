package singbox

import (
	"context"
	"slices"
	"testing"
)

// Перехват будится раньше досоздания ProxyN: то может надолго встать на
// обновляющейся подписке.
func TestOperator_ResumeAfterUserStart_HookBeforeSubscriptionProxies(t *testing.T) {
	op := newTestOperator(t, nil)
	sleepingBinary(t, op)
	op.proxyMgr = &fakeProxies{}
	var order []string
	op.SetAfterStart(func(context.Context) error { order = append(order, "hook"); return nil })
	op.SetSubscriptionProxySync(func(context.Context) error { order = append(order, "subscriptions"); return nil })

	if err := op.Control(context.Background(), "start"); err != nil {
		t.Fatalf("Control(start): %v", err)
	}
	if !slices.Equal(order, []string{"hook", "subscriptions"}) {
		t.Fatalf("order = %v", order)
	}
}
