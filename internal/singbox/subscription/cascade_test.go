package subscription

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
)

type fakeDetourValidator struct {
	reject map[string]error
}

func (f fakeDetourValidator) ValidateDetour(_ context.Context, _ []string, target string) error {
	if err, ok := f.reject[target]; ok {
		return err
	}
	return nil
}

func TestMaterializeMemberOutboundWithEgress(t *testing.T) {
	raw := []byte(`{"type":"vless","tag":"old","server":"1.2.3.4","server_port":443}`)

	withDetour := materializeMemberOutboundWithEgress(raw, "sub-1-m1", "", "awg-1", false, false, nil)
	var m1 map[string]any
	if err := json.Unmarshal(withDetour, &m1); err != nil {
		t.Fatal(err)
	}
	if m1["detour"] != "awg-1" {
		t.Fatalf("detour=%v want awg-1", m1["detour"])
	}
	if _, ok := m1["bind_interface"]; ok {
		t.Fatalf("bind_interface should not be present: %v", m1)
	}

	// Переключение с detour на bind_interface при clearDetour=true очищает detour.
	withFakeIface(t, "eth3")
	switched := materializeMemberOutboundWithEgress(withDetour, "sub-1-m1", "eth3", "", true, false, nil)
	var m2 map[string]any
	if err := json.Unmarshal(switched, &m2); err != nil {
		t.Fatal(err)
	}
	if _, ok := m2["detour"]; ok {
		t.Fatalf("detour should be cleared, got %v", m2["detour"])
	}
	if m2["bind_interface"] != "eth3" {
		t.Fatalf("bind_interface=%v want eth3", m2["bind_interface"])
	}

	// Без clearDetour существующий внутренний detour у узла (Clash chain) сохраняется.
	preserved := materializeMemberOutboundWithEgress(withDetour, "sub-1-m1", "", "", false, false, nil)
	var m3 map[string]any
	if err := json.Unmarshal(preserved, &m3); err != nil {
		t.Fatal(err)
	}
	if m3["detour"] != "awg-1" {
		t.Fatalf("internal detour should be preserved when clearDetour=false, got %v", m3["detour"])
	}
}

func TestSubscriptionCascade_CreateUpdateAndReconcile(t *testing.T) {
	svc, mut := newTestService(t)
	ctx := context.Background()

	svc.SetDetourValidator(fakeDetourValidator{
		reject: map[string]error{"bad-tag": ErrDetourNotSelectable},
	})
	available := false
	svc.SetOutboundAvailability(func(_ context.Context, tag string) bool {
		if tag == "awg-1" {
			return available
		}
		return true
	})

	// Взаимоисключение bind_interface и detour при создании.
	withFakeIface(t, "eth3")
	if _, err := svc.Create(ctx, CreateInput{
		Label:         "both",
		Inline:        inlineSeedURL,
		BindInterface: "eth3",
		Detour:        "awg-1",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for bind+detour, got %v", err)
	}

	// Отклонённый валидатором target при создании.
	if _, err := svc.Create(ctx, CreateInput{
		Label:  "bad",
		Inline: inlineSeedURL,
		Detour: "bad-tag",
	}); !errors.Is(err, ErrDetourNotSelectable) {
		t.Fatalf("expected ErrDetourNotSelectable, got %v", err)
	}

	// Создание с остановившимся awg-1 → fail-closed "block".
	sub, err := svc.Create(ctx, CreateInput{
		Label:   "c1",
		Inline:  inlineSeedURL,
		Detour:  "awg-1",
		Enabled: true,
	})
	if err != nil {
		t.Fatalf("Create failed: %v", err)
	}
	if sub.Detour != "awg-1" {
		t.Fatalf("sub.Detour=%q want awg-1", sub.Detour)
	}
	for _, ob := range mut.SubscriptionOutbounds() {
		if tag, _ := ob["tag"].(string); strings.HasPrefix(tag, sub.SelectorTag+"-") {
			if ob["detour"] != "block" {
				t.Fatalf("stopped awg-1 member %s detour=%v want block", tag, ob["detour"])
			}
		}
	}
	degraded, reason := svc.EgressStatus(ctx, *sub)
	if !degraded || reason == "" {
		t.Fatalf("expected degraded status while awg-1 is stopped, got degraded=%v reason=%q", degraded, reason)
	}

	// Включаем awg-1 и вызываем ReconcileCascadeDetours → "block" меняется на "awg-1".
	available = true
	if err := svc.ReconcileCascadeDetours(ctx); err != nil {
		t.Fatalf("ReconcileCascadeDetours: %v", err)
	}
	for _, ob := range mut.SubscriptionOutbounds() {
		if tag, _ := ob["tag"].(string); strings.HasPrefix(tag, sub.SelectorTag+"-") {
			if ob["detour"] != "awg-1" {
				t.Fatalf("after reconcile member %s detour=%v want awg-1", tag, ob["detour"])
			}
		}
	}
	degraded, reason = svc.EgressStatus(ctx, *sub)
	if degraded {
		t.Fatalf("expected non-degraded after reconcile, got degraded=%v reason=%q", degraded, reason)
	}

	// AddManualMember наследует sub.Detour, а GetMemberOutbound снимает его.
	sub, err = svc.AddManualMember(ctx, sub.ID, inlineManualURL)
	if err != nil {
		t.Fatalf("AddManualMember: %v", err)
	}
	lastTag := sub.MemberTags[len(sub.MemberTags)-1]
	parsed, err := svc.GetMemberOutbound(sub.ID, lastTag)
	if err != nil {
		t.Fatalf("GetMemberOutbound: %v", err)
	}
	var extracted map[string]any
	if err := json.Unmarshal(parsed.Outbound, &extracted); err != nil {
		t.Fatal(err)
	}
	if _, hasDetour := extracted["detour"]; hasDetour {
		t.Fatalf("GetMemberOutbound should strip subscription detour, got %v", extracted["detour"])
	}

	// Взаимоисключение и цикл при Update + откат store.
	if _, err := svc.Update(sub.ID, UpdatePatch{BindInterface: &[]string{"eth3"}[0], Detour: &[]string{"awg-1"}[0]}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput on Update bind+detour, got %v", err)
	}

	svc.SetGraphChecker(func(_ []EdgeOverride) error {
		return errors.New("cycle detected")
	})
	other := "tunnel-x"
	if _, err := svc.Update(sub.ID, UpdatePatch{Detour: &other}); err == nil {
		t.Fatalf("expected cycle error on Update")
	}
	got, _ := svc.Get(sub.ID)
	if got.Detour != "awg-1" {
		t.Fatalf("Update failure did not roll back Detour: got %q want awg-1", got.Detour)
	}
	svc.SetGraphChecker(nil)

	// Переименование цели через RenameDetourTarget.
	if err := svc.RenameDetourTarget(ctx, "awg-1", "awg-renamed"); err != nil {
		t.Fatalf("RenameDetourTarget: %v", err)
	}
	got, _ = svc.Get(sub.ID)
	if got.Detour != "awg-renamed" {
		t.Fatalf("RenameDetourTarget did not update store: got %q", got.Detour)
	}

	// Сброс detour на пустую строку очищает detour у всех членов.
	empty := ""
	if _, err := svc.Update(sub.ID, UpdatePatch{Detour: &empty}); err != nil {
		t.Fatalf("clear detour failed: %v", err)
	}
	for _, ob := range mut.SubscriptionOutbounds() {
		if tag, _ := ob["tag"].(string); strings.HasPrefix(tag, sub.SelectorTag+"-") {
			if _, ok := ob["detour"]; ok {
				t.Fatalf("expected detour cleared on member %s, got %v", tag, ob["detour"])
			}
		}
	}
}

func TestGroupCascade_CreateUpdateAndDeleteClones(t *testing.T) {
	svc, mut, _ := newTestServiceWithGroups(t)
	ctx := context.Background()

	subA, err := svc.Create(ctx, CreateInput{Label: "a", Inline: inlineSeedURL, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	subB, err := svc.Create(ctx, CreateInput{Label: "b", Inline: inlineManualURL, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}

	// Сводная группа не может использовать одну из входящих подписок как detour.
	if _, err := svc.CreateGroup(ctx, GroupCreateInput{
		Label:              "agg",
		Mode:               ModeSelector,
		UseSubscriptionIDs: []string{subA.ID, subB.ID},
		Detour:             subA.SelectorTag,
		Enabled:            true,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for member subscription detour, got %v", err)
	}

	// Создание группы с detour на внешний узел материализует aggm- клоны.
	g, err := svc.CreateGroup(ctx, GroupCreateInput{
		Label:              "agg",
		Mode:               ModeSelector,
		UseSubscriptionIDs: []string{subA.ID, subB.ID},
		Detour:             "awg-1",
		Enabled:            true,
	})
	if err != nil {
		t.Fatalf("CreateGroup: %v", err)
	}
	body := groupOutboundBody(t, mut, g.Tag)
	outbounds, _ := body["outbounds"].([]any)
	if len(outbounds) != 2 {
		t.Fatalf("expected 2 outbounds in group, got %v", outbounds)
	}
	prefix := aggMemberClonePrefix(*g)
	for _, rawTag := range outbounds {
		tag, _ := rawTag.(string)
		if !strings.HasPrefix(tag, prefix) {
			t.Fatalf("expected group outbound %q to have prefix %q", tag, prefix)
		}
		var clone map[string]any
		if err := json.Unmarshal(mut.bodies[tag], &clone); err != nil {
			t.Fatalf("missing clone %q: %v", tag, err)
		}
		if clone["detour"] != "awg-1" {
			t.Fatalf("clone %q detour=%v want awg-1", tag, clone["detour"])
		}
	}

	// При удалении группы её aggm- клоны также вычищаются.
	if err := svc.DeleteGroup(ctx, g.ID); err != nil {
		t.Fatalf("DeleteGroup: %v", err)
	}
	for _, ob := range mut.SubscriptionOutbounds() {
		if tag, _ := ob["tag"].(string); strings.HasPrefix(tag, prefix) {
			t.Fatalf("stale clone %q left after DeleteGroup", tag)
		}
	}
}

func TestMarshalSlotForStandaloneCheck_RewritesExternalDetour(t *testing.T) {
	cfg := slotConfig{
		Outbounds: []any{
			map[string]any{"tag": "sub-1-a", "type": "vless", "detour": "awg-1"},
			map[string]any{"tag": "sub-1-b", "type": "vless", "detour": "sub-1-a"},
		},
	}
	raw, err := marshalSlotForStandaloneCheck(cfg)
	if err != nil {
		t.Fatal(err)
	}
	var parsed struct {
		Outbounds []map[string]any `json:"outbounds"`
	}
	if err := json.Unmarshal(raw, &parsed); err != nil {
		t.Fatal(err)
	}
	if parsed.Outbounds[0]["detour"] != "direct" {
		t.Fatalf("external detour=%v want direct", parsed.Outbounds[0]["detour"])
	}
	if parsed.Outbounds[1]["detour"] != "sub-1-a" {
		t.Fatalf("internal detour=%v want sub-1-a", parsed.Outbounds[1]["detour"])
	}
}
