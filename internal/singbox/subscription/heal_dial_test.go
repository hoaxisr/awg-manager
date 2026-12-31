package subscription

import (
	"context"
	"testing"
)

// Слот от прежней версии: у inline-подписки привязка есть в настройках, но не у
// сервера. Старт обязан вернуть её; без расхождения — ни одной перезагрузки.
func TestHealMemberDial(t *testing.T) {
	svc, mut := newTestService(t)
	ctx := context.Background()
	sub, err := svc.Create(ctx, CreateInput{Label: "i", Inline: inlineSeedURL, Enabled: true, BindInterface: "eth3"})
	if err != nil {
		t.Fatal(err)
	}
	tag := sub.MemberTags[0]
	if err := mut.UpdateOutbound(tag, materializeMemberOutbound(mut.bodies[tag], tag, memberDial{})); err != nil {
		t.Fatal(err)
	}
	if got := memberBinds(mut, sub)[tag]; got != nil {
		t.Fatalf("setup: bind_interface=%v", got)
	}

	for i, wantReloads := range []int{1, 0} {
		before := mut.reloads
		if err := svc.HealMemberDial(ctx); err != nil {
			t.Fatal(err)
		}
		if got := memberBinds(mut, sub)[tag]; got != "eth3" {
			t.Fatalf("run %d: bind_interface=%v, want eth3", i, got)
		}
		if got := mut.reloads - before; got != wantReloads {
			t.Fatalf("run %d: reloads=%d, want %d", i, got, wantReloads)
		}
	}
}
