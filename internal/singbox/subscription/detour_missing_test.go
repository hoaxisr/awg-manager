package subscription

import (
	"bytes"
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

const cascadeExit = `{"outbounds":[{"type":"direct","tag":"awg-nl","bind_interface":"nwg0"}]}`

// newRealCascade — служба на настоящем адаптере и оркестраторе: файловая
// подписка «Provider» из двух серверов, выход awg-nl в соседнем слоте. setExit
// переписывает этот слот, slot читает файл подписок.
func newRealCascade(t *testing.T, detour string) (svc *Service, sub *Subscription, src string, setExit func(string), slot func() []byte) {
	t.Helper()
	adapter, _ := newIssue491Harness(t)
	setExit = func(body string) {
		t.Helper()
		if err := adapter.orch.Save(orchestrator.SlotRouter, []byte(body)); err != nil {
			t.Fatal(err)
		}
	}
	setExit(cascadeExit)
	store, err := NewStore(filepath.Join(t.TempDir(), "subs.json"))
	if err != nil {
		t.Fatal(err)
	}
	svc = NewService(store, adapter)
	svc.SetNDMSProxyEnabled(func() bool { return false })
	svc.SetCascadeTargets(fakeCascade{})
	src = filepath.Join(fileSandbox(t, svc), "sub.txt")
	if err := os.WriteFile(src, []byte(inlineSeedURL+inlineManualURL), 0o600); err != nil {
		t.Fatal(err)
	}
	if sub, err = svc.Create(context.Background(), CreateInput{Label: "Provider", Path: src, Enabled: true, Detour: detour}); err != nil {
		t.Fatal(err)
	}
	slot = func() []byte {
		t.Helper()
		data, err := os.ReadFile(filepath.Join(adapter.orch.ConfigDir(), "13-subscriptions.json"))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	return svc, sub, src, setExit, slot
}

// Выхода каскада больше нет (копия, ручная правка): обновление называет подписку
// и выход, серверы не выбрасывает и файл не трогает. Выход вернулся — следующее
// обновление проходит.
func TestRefresh_DetourTargetMissing(t *testing.T) {
	svc, sub, src, setExit, slot := newRealCascade(t, "awg-nl")
	ctx := context.Background()
	before := slot()
	setExit(`{"outbounds":[]}`)
	if err := os.WriteFile(src, []byte(inlineSeedURL), 0o600); err != nil {
		t.Fatal(err)
	}

	_, err := svc.Refresh(ctx, sub.ID)
	var missing *DetourMissingError
	if !errors.As(err, &missing) || missing.Name != "Provider" || missing.Target != "awg-nl" || !errors.Is(err, ErrValidation) {
		t.Fatalf("err = %v", err)
	}
	if !bytes.Equal(slot(), before) {
		t.Fatalf("slot changed:\n%s", slot())
	}
	got, _ := svc.Get(sub.ID)
	if len(got.MemberTags) != 2 || got.LastError != missing.Error() {
		t.Fatalf("members=%v lastError=%q", got.MemberTags, got.LastError)
	}

	setExit(cascadeExit)
	if _, err := svc.Refresh(ctx, sub.ID); err != nil {
		t.Fatal(err)
	}
	if got, _ = svc.Get(sub.ID); len(got.MemberTags) != 1 || got.LastError != "" || bytes.Equal(slot(), before) {
		t.Fatalf("not applied: members=%v lastError=%q", got.MemberTags, got.LastError)
	}
}

// Висячий detour, который прислал провайдер, — не настройка подписки: совет
// выбрать другой выход был бы ложным.
func TestRefresh_ProviderDetourMissing(t *testing.T) {
	svc, sub, src, _, _ := newRealCascade(t, "")
	body := `{"outbounds":[{"type":"vless","tag":"p","server":"p.example","server_port":443,"uuid":"aaaaaaaa-bbbb-cccc-dddd-000000000001","detour":"own"}]}`
	if err := os.WriteFile(src, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	_, err := svc.Refresh(context.Background(), sub.ID)
	var missing *DetourMissingError
	if !errors.Is(err, ErrValidation) || errors.As(err, &missing) {
		t.Fatalf("err = %v", err)
	}
}

// Лечение на старте, которое не удалось применить, не оставляет полуфабриката:
// файл прежний, а следующий старт доводит дело до конца.
func TestHealMemberDial_ReloadFailed(t *testing.T) {
	svc, sub, _, setExit, slot := newRealCascade(t, "")
	ctx := context.Background()
	detour := "awg-nl"
	if _, err := svc.store.Update(sub.ID, UpdatePatch{Detour: &detour}); err != nil {
		t.Fatal(err)
	}
	before := slot()
	setExit(`{"outbounds":[]}`)
	if err := svc.HealMemberDial(ctx); err == nil {
		t.Fatal("expected error")
	}
	if !bytes.Equal(slot(), before) {
		t.Fatalf("slot changed:\n%s", slot())
	}
	setExit(cascadeExit)
	if err := svc.HealMemberDial(ctx); err != nil {
		t.Fatal(err)
	}
	if n := bytes.Count(slot(), []byte(`"detour": "awg-nl"`)); n != 2 {
		t.Fatalf("healed %d servers, want 2:\n%s", n, slot())
	}
}
