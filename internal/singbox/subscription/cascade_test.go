package subscription

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// fakeCascade — цели awg-nl (свой DNS) и awg-de.
type fakeCascade struct{}

func (fakeCascade) CheckDetour(_, detour string) error {
	if detour != "awg-nl" && detour != "awg-de" {
		return singbox.ErrDetourTarget
	}
	return nil
}

func (fakeCascade) DetourDNS(detour string) (string, error) {
	return map[string]string{"awg-nl": "dns-awg-nl"}[detour], nil
}

func newCascadeService(t *testing.T) (*Service, *fakeMutator) {
	t.Helper()
	svc, mut := newTestService(t)
	svc.SetCascadeTargets(fakeCascade{})
	return svc, mut
}

// wantDetour — у каждого сервера подписки в слоте каскад detour (nil — нет).
func wantDetour(t *testing.T, mut *fakeMutator, sub *Subscription, members int, detour any) {
	t.Helper()
	if len(sub.MemberTags) != members {
		t.Fatalf("members = %v, want %d", sub.MemberTags, members)
	}
	for _, tag := range sub.MemberTags {
		if got := slotBody(t, mut, tag)["detour"]; got != detour {
			t.Errorf("%s: detour = %v, want %v", tag, got, detour)
		}
	}
}

func slotBody(t *testing.T, mut *fakeMutator, tag string) map[string]any {
	t.Helper()
	var ob map[string]any
	if err := json.Unmarshal(mut.bodies[tag], &ob); err != nil {
		t.Fatalf("%s: %v", tag, err)
	}
	return ob
}

const naiveURL = "naive+https://u:p@n.example:443#N"

// Каскад ставится всем серверам при создании, ручном добавлении, смене цели,
// смене режима и фильтра; снятие убирает его у всех.
func TestService_Detour_Lifecycle(t *testing.T) {
	svc, mut := newCascadeService(t)
	ctx := context.Background()
	sub, err := svc.Create(ctx, CreateInput{Label: "i", Inline: inlineSeedURL + naiveURL, Enabled: true, Detour: "awg-nl"})
	if err != nil {
		t.Fatal(err)
	}
	wantDetour(t, mut, sub, 2, "awg-nl")
	if sub, err = svc.AddManualMember(ctx, sub.ID, inlineManualURL); err != nil {
		t.Fatal(err)
	}
	wantDetour(t, mut, sub, 3, "awg-nl")
	naiveDNS := func() any {
		for _, tag := range sub.MemberTags {
			if ob := slotBody(t, mut, tag); ob["type"] == "naive" {
				r, _ := ob["domain_resolver"].(map[string]any)
				return r["server"]
			}
		}
		t.Fatal("naive member lost")
		return nil
	}
	if got := naiveDNS(); got != "dns-awg-nl" {
		t.Errorf("naive resolver = %v", got)
	}

	str := func(s string) *string { return &s }
	mode, on := ModeURLTest, true
	for _, step := range []struct {
		name  string
		patch UpdatePatch
		want  any
	}{
		{"mode", UpdatePatch{Mode: &mode}, "awg-nl"},
		{"mlkem", UpdatePatch{MLKEMOff: &on}, "awg-nl"},
		{"another target", UpdatePatch{Detour: str("awg-de")}, "awg-de"},
		{"cleared", UpdatePatch{Detour: str("")}, nil},
		{"back", UpdatePatch{Detour: str("awg-nl")}, "awg-nl"},
	} {
		if sub, err = svc.Update(sub.ID, step.patch); err != nil {
			t.Fatalf("%s: %v", step.name, err)
		}
		t.Log(step.name)
		wantDetour(t, mut, sub, 3, step.want)
		if step.want != "awg-nl" {
			if got := naiveDNS(); got != nil {
				t.Errorf("%s: naive resolver = %v", step.name, got)
			}
		}
	}
	// Фильтр разбирает источник заново: тела собираются с нуля.
	if sub, err = svc.Update(sub.ID, UpdatePatch{FilterExclude: str("^N$")}); err != nil {
		t.Fatal(err)
	}
	wantDetour(t, mut, sub, 1, "awg-nl")
}

func TestService_Detour_Refusals(t *testing.T) {
	svc, mut := newCascadeService(t)
	ctx := context.Background()
	for _, tc := range []struct {
		detour, bind string
		want         error
	}{{"sub-12345678", "", singbox.ErrDetourTarget}, {"awg-nl", "eth3", ErrDetourWithBind}} {
		if _, err := svc.Create(ctx, CreateInput{Label: "i", Inline: inlineSeedURL, Detour: tc.detour, BindInterface: tc.bind}); !errors.Is(err, tc.want) {
			t.Errorf("create %+v: %v", tc, err)
		}
	}
	if len(svc.List()) != 0 {
		t.Fatal("refused subscription is in the store")
	}

	sub, err := svc.Create(ctx, CreateInput{Label: "i", Inline: inlineSeedURL, Enabled: true, BindInterface: "eth3"})
	if err != nil {
		t.Fatal(err)
	}
	str := func(s string) *string { return &s }
	for _, tc := range []struct {
		patch UpdatePatch
		want  error
	}{
		{UpdatePatch{Detour: str("nope"), BindInterface: str("")}, singbox.ErrDetourTarget},
		{UpdatePatch{Detour: str("awg-nl")}, ErrDetourWithBind}, // привязка осталась прежней
	} {
		if _, err := svc.Update(sub.ID, tc.patch); !errors.Is(err, tc.want) {
			t.Errorf("update: %v, want %v", err, tc.want)
		}
	}
	if got, _ := svc.Get(sub.ID); got.Detour != "" || got.BindInterface != "eth3" {
		t.Fatalf("store changed on refusal: %+v", got)
	}
	wantDetour(t, mut, sub, 1, nil)

	// Привязка → каскад одним сохранением.
	if sub, err = svc.Update(sub.ID, UpdatePatch{Detour: str("awg-nl"), BindInterface: str("")}); err != nil {
		t.Fatal(err)
	}
	wantDetour(t, mut, sub, 1, "awg-nl")
	if got := slotBody(t, mut, sub.MemberTags[0])["bind_interface"]; got != nil {
		t.Errorf("bind_interface = %v left next to detour", got)
	}

	// Запись не прошла — настройка возвращается: иначе экран показал бы каскад,
	// которого в конфиге нет.
	mut.reloadErr = errors.New("reload failed")
	if _, err := svc.Update(sub.ID, UpdatePatch{Detour: str("awg-de")}); err == nil {
		t.Fatal("expected error")
	}
	if got, _ := svc.Get(sub.ID); got.Detour != "awg-nl" {
		t.Fatalf("detour = %q after failed apply", got.Detour)
	}
}

// Свой detour сервера из источника подписка не трогает — ни ставя каскад, ни
// снимая.
func TestMaterializeMemberOutbound_ProviderDetour(t *testing.T) {
	raw := []byte(`{"type":"vless","server":"1.2.3.4","server_port":443,"detour":"own"}`)
	for _, d := range []memberDial{{detour: "awg-nl"}, {prevDetour: "awg-nl"}} {
		var ob map[string]any
		if err := json.Unmarshal(materializeMemberOutbound(raw, "t", d), &ob); err != nil {
			t.Fatal(err)
		}
		if ob["detour"] != "own" {
			t.Errorf("%+v: detour = %v", d, ob["detour"])
		}
	}
}

// Сервер выпал из выдачи, но на него ссылается другой слот: из источника он
// больше не придёт. Каскад, заданный, сменённый или снятый вместе с обновлением,
// обязан дойти и до него: иначе трафик соседа пошёл бы мимо каскада или через
// прежний.
func TestService_Detour_KeptOrphan(t *testing.T) {
	filter, mlkemOn := ".", false
	for _, tc := range []struct {
		from, to string
		with     UpdatePatch // что ещё меняется в том же сохранении и ведёт к обновлению
	}{
		{"", "awg-nl", UpdatePatch{FilterInclude: &filter}},
		{"awg-nl", "awg-de", UpdatePatch{FilterInclude: &filter}},
		{"awg-nl", "", UpdatePatch{FilterInclude: &filter}},
		{"awg-nl", "awg-de", UpdatePatch{MLKEMOff: &mlkemOn}},
		{"awg-nl", "", UpdatePatch{MLKEMOff: &mlkemOn}},
	} {
		t.Run(tc.from+"→"+tc.to, func(t *testing.T) {
			svc, mut := newCascadeService(t)
			mut.slot = map[string]bool{}
			ctx := context.Background()
			path := filepath.Join(fileSandbox(t, svc), "sub.txt")
			write := func(body string) {
				t.Helper()
				if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
					t.Fatal(err)
				}
			}
			write(inlineSeedURL + inlineManualURL)
			sub, err := svc.Create(ctx, CreateInput{Label: "f", Path: path, Enabled: true, Detour: tc.from, MLKEMOff: true})
			if err != nil {
				t.Fatal(err)
			}
			orphan := sub.MemberTags[1]
			svc.mutator = &refMutator{fakeMutator: mut, refs: map[string]bool{orphan: true}}
			write(inlineSeedURL)
			tc.with.Detour = &tc.to
			if sub, err = svc.Update(sub.ID, tc.with); err != nil {
				t.Fatal(err)
			}
			var want any
			if tc.to != "" {
				want = tc.to
			}
			wantDetour(t, mut, sub, 1, want)
			if got := slotBody(t, mut, orphan)["detour"]; got != want {
				t.Fatalf("orphan detour = %v, want %v", got, want)
			}
		})
	}
}

type refMutator struct {
	*fakeMutator
	refs map[string]bool
}

func (m *refMutator) ReferencedAmong([]string) (map[string]bool, error) { return m.refs, nil }

// Питание пропало между записью настроек и слота: каскад в store есть, у сервера
// нет. Старт обязан поставить его.
func TestHealMemberDial_Detour(t *testing.T) {
	svc, mut := newCascadeService(t)
	ctx := context.Background()
	sub, err := svc.Create(ctx, CreateInput{Label: "i", Inline: inlineSeedURL, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	detour := "awg-nl"
	if _, err := svc.store.Update(sub.ID, UpdatePatch{Detour: &detour}); err != nil {
		t.Fatal(err)
	}
	for i, want := range []int{1, 0} { // второй старт ничего не пишет
		reloads, writes := mut.reloads, len(mut.updatedOutbounds)
		if err := svc.HealMemberDial(ctx); err != nil {
			t.Fatal(err)
		}
		wantDetour(t, mut, sub, 1, "awg-nl")
		if r, w := mut.reloads-reloads, len(mut.updatedOutbounds)-writes; r != want || w != want {
			t.Fatalf("run %d: reloads=%d writes=%d, want %d", i, r, w, want)
		}
	}
}

// Перенос сервера в отдельный туннель сохраняет каскад подписки; чужой detour —
// отказ.
func TestService_GetMemberOutbound_Detour(t *testing.T) {
	svc, mut := newCascadeService(t)
	sub, err := svc.Create(context.Background(), CreateInput{Label: "i", Inline: inlineSeedURL, Enabled: true, Detour: "awg-nl"})
	if err != nil {
		t.Fatal(err)
	}
	tag := sub.MemberTags[0]
	parsed, err := svc.GetMemberOutbound(sub.ID, tag)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(parsed.Outbound), `"detour":"awg-nl"`) {
		t.Fatalf("cascade lost: %s", parsed.Outbound)
	}
	mut.bodies[tag] = []byte(`{"type":"vless","server":"h","server_port":443,"detour":"own"}`)
	if _, err := svc.GetMemberOutbound(sub.ID, tag); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("foreign detour: %v", err)
	}
}

// crossSlotValidator — как sing-box: сервер DNS из соседнего слота в отдельной
// проверке не находится; "bad" отбраковывается всегда.
type crossSlotValidator struct{}

func (crossSlotValidator) Validate(_ context.Context, dir string) error {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return err
	}
	data, err := os.ReadFile(filepath.Join(dir, "13-subscriptions.json"))
	if err != nil {
		return nil
	}
	var cfg slotConfig
	if err := json.Unmarshal(data, &cfg); err != nil {
		return err
	}
	for i, v := range cfg.Outbounds {
		ob, _ := v.(map[string]any)
		if strings.Contains(outboundTag(ob), "bad") {
			return fmt.Errorf("initialize outbound[%d]: rejected", i)
		}
		if len(entries) == 1 && ob["domain_resolver"] != nil {
			return fmt.Errorf("initialize outbound[%d]: domain resolver not found: dns-awg-nl", i)
		}
	}
	return nil
}

// Отбраковка одного сервера не уносит исправные серверы каскада: их ссылки ведут
// в соседний слот, которого в отдельной проверке нет.
func TestFlush_StandaloneKeepsCascadedMembers(t *testing.T) {
	adapter, _ := newIssue491Harness(t)
	if err := adapter.orch.Save(orchestrator.SlotRouter, []byte(`{"dns":{"servers":[{"type":"udp","tag":"dns-awg-nl","server":"10.9.9.54"}]}}`)); err != nil {
		t.Fatal(err)
	}
	adapter.orch.SetValidator(crossSlotValidator{})
	for i, tag := range []string{"sub-x-bad", "sub-x-good"} {
		ob := map[string]any{}
		_ = json.Unmarshal(validVlessJSON(fmt.Sprintf("10.0.0.%d", i+1)), &ob)
		ob["domain_resolver"] = map[string]any{"server": "dns-awg-nl"}
		raw, _ := json.Marshal(ob)
		if err := adapter.AddOutbound(tag, raw); err != nil {
			t.Fatal(err)
		}
	}
	if err := adapter.Reload(context.Background()); err != nil {
		t.Fatal(err)
	}
	got := adapter.SubscriptionOutbounds()
	if len(got) != 1 || got[0]["tag"] != "sub-x-good" || got[0]["domain_resolver"] == nil {
		t.Fatalf("slot = %v", got)
	}
}
