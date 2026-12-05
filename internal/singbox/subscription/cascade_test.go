package subscription

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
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

	// Создание urltest-подписки с остановившимся awg-1 → fail-closed:
	// detour снят, urltest понижен в пассивный selector, inbound-правило в action:reject.
	sub, err := svc.Create(ctx, CreateInput{
		Label:   "c1",
		Inline:  inlineSeedURL,
		Mode:    ModeURLTest,
		Detour:  "awg-1",
		Enabled: true,
	})
	if err != nil {
		t.Fatalf("Create failed: %v", err)
	}
	if sub.Detour != "awg-1" {
		t.Fatalf("sub.Detour=%q want awg-1", sub.Detour)
	}
	var selType string
	for _, ob := range mut.SubscriptionOutbounds() {
		tag, _ := ob["tag"].(string)
		if tag == sub.SelectorTag {
			selType, _ = ob["type"].(string)
			continue
		}
		if strings.HasPrefix(tag, sub.SelectorTag+"-") {
			if _, hasDetour := ob["detour"]; hasDetour {
				t.Fatalf("stopped awg-1 member %s must strip detour, got %v", tag, ob["detour"])
			}
		}
	}
	if selType != "selector" {
		t.Fatalf("degraded urltest selector type=%q want passive selector", selType)
	}
	if rule := mut.routeRulesByIn[sub.InboundTag]; rule == nil || rule["action"] != "reject" {
		t.Fatalf("expected route action:reject for degraded sub inbound %s, got %+v", sub.InboundTag, rule)
	}
	degraded, reason := svc.EgressStatus(ctx, *sub)
	if !degraded || reason == "" {
		t.Fatalf("expected degraded status while awg-1 is stopped, got degraded=%v reason=%q", degraded, reason)
	}

	// Включаем awg-1 и вызываем ReconcileCascadeDetours → восстанавливаются detour="awg-1", type="urltest" и route rule.
	available = true
	if err := svc.ReconcileCascadeDetours(ctx); err != nil {
		t.Fatalf("ReconcileCascadeDetours: %v", err)
	}
	selType = ""
	for _, ob := range mut.SubscriptionOutbounds() {
		tag, _ := ob["tag"].(string)
		if tag == sub.SelectorTag {
			selType, _ = ob["type"].(string)
			continue
		}
		if strings.HasPrefix(tag, sub.SelectorTag+"-") {
			if ob["detour"] != "awg-1" {
				t.Fatalf("after reconcile member %s detour=%v want awg-1", tag, ob["detour"])
			}
		}
	}
	if selType != "urltest" {
		t.Fatalf("after reconcile group type=%q want urltest", selType)
	}
	if rule := mut.routeRulesByIn[sub.InboundTag]; rule == nil || rule["outbound"] != sub.SelectorTag || rule["action"] != nil {
		t.Fatalf("after reconcile expected route outbound=%s without reject, got %+v", sub.SelectorTag, rule)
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

type fakeEgressResolver struct {
	resolve func(ctx context.Context, bindInterface, detour string) (EgressTransportSpec, error)
}

func (f fakeEgressResolver) ResolveFetchTransport(ctx context.Context, bindInterface, detour string) (EgressTransportSpec, error) {
	return f.resolve(ctx, bindInterface, detour)
}

func TestFetchWithEgress_ProxyAndGuards(t *testing.T) {
	var proxiedHost string
	proxySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		proxiedHost = r.Host
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte(inlineSeedURL))
	}))
	defer proxySrv.Close()

	body, _, err := FetchWithEgress(context.Background(), "http://sub.example.invalid/feed", nil, FetchOpts{}, EgressTransportSpec{
		ProxyURL: proxySrv.URL,
	})
	if err != nil {
		t.Fatalf("FetchWithEgress via proxy: %v", err)
	}
	if proxiedHost != "sub.example.invalid" {
		t.Fatalf("proxiedHost=%q want sub.example.invalid", proxiedHost)
	}
	if !strings.Contains(string(body), "vless://") {
		t.Fatalf("unexpected body: %q", string(body))
	}

	if _, _, err := FetchWithEgress(context.Background(), "http://127.0.0.1/feed", nil, FetchOpts{}, EgressTransportSpec{
		ProxyURL: proxySrv.URL,
	}); err == nil {
		t.Fatal("expected loopback URL rejection")
	}
}

func TestSubscriptionFetchViaEgress_ServiceFlow(t *testing.T) {
	svc, mut := newTestService(t)
	ctx := context.Background()

	// Seed target feed via fake HTTP proxy (so direct FetchWithContext fails on .invalid).
	proxySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(inlineSeedURL))
	}))
	defer proxySrv.Close()

	var resolveErr error
	svc.SetEgressTransportResolver(fakeEgressResolver{
		resolve: func(_ context.Context, bindInterface, detour string) (EgressTransportSpec, error) {
			if resolveErr != nil {
				return EgressTransportSpec{}, resolveErr
			}
			return EgressTransportSpec{ProxyURL: proxySrv.URL}, nil
		},
	})

	// Запрещено включать FetchViaEgress для AWG3-endpoint.
	if _, err := svc.Create(ctx, CreateInput{
		Label:          "awg3-sub",
		URL:            "http://sub.example.invalid/feed",
		Detour:         "awg3-de",
		FetchViaEgress: true,
		Enabled:        true,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for awg3 FetchViaEgress, got %v", err)
	}

	// Создание URL-подписки с detour + FetchViaEgress=true идёт через прокси.
	sub, err := svc.Create(ctx, CreateInput{
		Label:          "egress-fetch",
		URL:            "http://sub.example.invalid/feed",
		Detour:         "tun-proxy",
		FetchViaEgress: true,
		Enabled:        true,
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}
	if !sub.FetchViaEgress {
		t.Fatal("expected sub.FetchViaEgress=true")
	}
	if len(sub.MemberTags) == 0 {
		t.Fatal("expected parsed members via egress fetch")
	}

	// При недоступном выходе Refresh не утекает напрямую и пишет LastError (fail-closed).
	resolveErr = errors.New("туннель остановлен")
	if _, err := svc.Refresh(ctx, sub.ID); err == nil {
		t.Fatal("expected fail-closed refresh error when egress unavailable")
	}
	gotErrSub, _ := svc.Get(sub.ID)
	if !strings.Contains(gotErrSub.LastError, "туннель остановлен") {
		t.Fatalf("expected LastError to preserve resolver failure, got %q", gotErrSub.LastError)
	}

	// Восстановление цели очищает LastError при очередном Refresh.
	resolveErr = nil
	if _, err := svc.Refresh(ctx, sub.ID); err != nil {
		t.Fatalf("Refresh recovery: %v", err)
	}
	gotOKSub, _ := svc.Get(sub.ID)
	if gotOKSub.LastError != "" {
		t.Fatalf("expected LastError cleared, got %q", gotOKSub.LastError)
	}

	// Изменение только FetchViaEgress через Update не вызывает Reload и сохраняет флаг;
	// переключение выхода обратно на auto автоматически сбрасывает FetchViaEgress.
	reloadsBefore := mut.reloads
	off := false
	updated, err := svc.Update(sub.ID, UpdatePatch{FetchViaEgress: &off})
	if err != nil {
		t.Fatalf("Update FetchViaEgress=false: %v", err)
	}
	if updated.FetchViaEgress || mut.reloads != reloadsBefore {
		t.Fatalf("unexpected FetchViaEgress=%v or reloads=%d (want %d)", updated.FetchViaEgress, mut.reloads, reloadsBefore)
	}
	on := true
	updated, err = svc.Update(sub.ID, UpdatePatch{FetchViaEgress: &on})
	if err != nil || !updated.FetchViaEgress {
		t.Fatalf("Update FetchViaEgress=true failed: updated=%+v err=%v", updated, err)
	}
	empty := ""
	cleared, err := svc.Update(sub.ID, UpdatePatch{Detour: &empty})
	if err != nil {
		t.Fatalf("Update clear Detour: %v", err)
	}
	if cleared.FetchViaEgress {
		t.Fatal("expected FetchViaEgress auto-cleared when switching egress to auto")
	}
}

func TestGroupCascade_DegradedURLTestBecomesSelectorAndReject(t *testing.T) {
	svc, mut, _ := newTestServiceWithGroups(t)
	ctx := context.Background()

	available := false
	svc.SetOutboundAvailability(func(_ context.Context, tag string) bool {
		if tag == "awg-1" {
			return available
		}
		return true
	})

	subA, err := svc.Create(ctx, CreateInput{Label: "a", Inline: inlineSeedURL, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	g, err := svc.CreateGroup(ctx, GroupCreateInput{
		Label:              "agg-url",
		Mode:               ModeURLTest,
		UseSubscriptionIDs: []string{subA.ID},
		Detour:             "awg-1",
		Enabled:            true,
	})
	if err != nil {
		t.Fatalf("CreateGroup: %v", err)
	}
	body := groupOutboundBody(t, mut, g.Tag)
	if body["type"] != "selector" {
		t.Fatalf("degraded urltest group type=%v want passive selector", body["type"])
	}
	if rule := mut.routeRulesByIn[g.InboundTag]; rule == nil || rule["action"] != "reject" {
		t.Fatalf("expected action:reject for degraded group inbound %s, got %+v", g.InboundTag, rule)
	}
	prefix := aggMemberClonePrefix(*g)
	for _, rawTag := range body["outbounds"].([]any) {
		tag, _ := rawTag.(string)
		if !strings.HasPrefix(tag, prefix) {
			t.Fatalf("unexpected member %q", tag)
		}
		var clone map[string]any
		_ = json.Unmarshal(mut.bodies[tag], &clone)
		if _, hasDetour := clone["detour"]; hasDetour {
			t.Fatalf("degraded clone %q must not keep detour=%v", tag, clone["detour"])
		}
	}

	// Включение awg-1 возвращает urltest, detour и маршрутизацию.
	available = true
	if err := svc.ReconcileCascadeDetours(ctx); err != nil {
		t.Fatalf("ReconcileCascadeDetours: %v", err)
	}
	body2 := groupOutboundBody(t, mut, g.Tag)
	if body2["type"] != "urltest" {
		t.Fatalf("restored group type=%v want urltest", body2["type"])
	}
	if rule := mut.routeRulesByIn[g.InboundTag]; rule == nil || rule["outbound"] != g.Tag || rule["action"] != nil {
		t.Fatalf("restored group rule=%+v want outbound=%s", rule, g.Tag)
	}
	for _, rawTag := range body2["outbounds"].([]any) {
		tag, _ := rawTag.(string)
		var clone map[string]any
		_ = json.Unmarshal(mut.bodies[tag], &clone)
		if clone["detour"] != "awg-1" {
			t.Fatalf("restored clone %q detour=%v want awg-1", tag, clone["detour"])
		}
	}
}

func TestRenameDetourTarget_FullRollbackOnFailure(t *testing.T) {
	svc, mut, _ := newTestServiceWithGroups(t)
	ctx := context.Background()

	sub1, err := svc.Create(ctx, CreateInput{Label: "s1", Inline: inlineSeedURL, Detour: "awg-1", Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	sub2, err := svc.Create(ctx, CreateInput{Label: "s2", Inline: inlineManualURL, Detour: "awg-1", Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	g1, err := svc.CreateGroup(ctx, GroupCreateInput{
		Label: "g1", Mode: ModeSelector, UseSubscriptionIDs: []string{sub1.ID}, Detour: "awg-1", Enabled: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	g2, err := svc.CreateGroup(ctx, GroupCreateInput{
		Label: "g2", Mode: ModeURLTest, UseSubscriptionIDs: []string{sub2.ID}, Detour: "awg-1", Enabled: true,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Сбой Reload откатывает все подписки и группы к прежнему detour.
	mut.reloadErr = errors.New("reload boom")
	rollbacksBefore := mut.rollbacks
	if err := svc.RenameDetourTarget(ctx, "awg-1", "awg-2"); err == nil {
		t.Fatal("expected error when Reload fails")
	}
	if mut.rollbacks <= rollbacksBefore {
		t.Fatalf("expected mut.Rollback() called on batch failure")
	}
	for _, id := range []string{sub1.ID, sub2.ID} {
		s, err := svc.Get(id)
		if err != nil || s.Detour != "awg-1" {
			t.Fatalf("sub %s Detour=%q after rollback (err=%v) want awg-1", id, s.Detour, err)
		}
	}
	for _, gid := range []string{g1.ID, g2.ID} {
		g, err := svc.GetGroup(gid)
		if err != nil || g.Detour != "awg-1" {
			t.Fatalf("group %s Detour=%q after rollback (err=%v) want awg-1", gid, g.Detour, err)
		}
	}

	// Успешный сценарий: единый Reload и все сущности переходят на awg-2.
	mut.reloadErr = nil
	reloadsBefore := mut.reloads
	if err := svc.RenameDetourTarget(ctx, "awg-1", "awg-2"); err != nil {
		t.Fatalf("RenameDetourTarget success path: %v", err)
	}
	if mut.reloads != reloadsBefore+1 {
		t.Fatalf("expected single batch Reload (+1), got %d -> %d", reloadsBefore, mut.reloads)
	}
	for _, id := range []string{sub1.ID, sub2.ID} {
		if s, _ := svc.Get(id); s.Detour != "awg-2" {
			t.Fatalf("sub %s Detour=%q want awg-2", id, s.Detour)
		}
	}
	for _, gid := range []string{g1.ID, g2.ID} {
		if g, _ := svc.GetGroup(gid); g.Detour != "awg-2" {
			t.Fatalf("group %s Detour=%q want awg-2", gid, g.Detour)
		}
	}
}
