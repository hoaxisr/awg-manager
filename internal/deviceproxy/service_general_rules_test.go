package deviceproxy

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// «По общим правилам»: buildSpec не собирает членов селектора (дорого на
// MIPS), помечает спек UseGeneralRules и очищает состояние деградации.
func TestBuildSpec_GeneralRules_SkipsSelectorMembersAndDegradation(t *testing.T) {
	var tunnelCalls atomic.Int32
	sb := &fakeSingboxOperator{
		running: true,
		tags:    []string{"proxy-a"},
		tagsHook: func() {
			tunnelCalls.Add(1)
		},
		availableTags: map[string]bool{"direct": true, "proxy-a": true},
	}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	s := NewService(Deps{Store: store, Singbox: sb})
	s.lastDegradedWarn = map[string]string{"office": "vpn" + degradedWarnSep + "direct"}

	spec, err := s.buildSpec(context.Background(), "office", Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: GeneralRulesOutbound,
	})
	if err != nil {
		t.Fatalf("buildSpec: %v", err)
	}
	if !spec.UseGeneralRules {
		t.Fatalf("UseGeneralRules = false, want true")
	}
	if spec.SelectedTag != "" {
		t.Fatalf("SelectedTag = %q, want empty sentinel must not leak as tag", spec.SelectedTag)
	}
	if len(spec.SBTags) != 0 || len(spec.AWGTags) != 0 {
		t.Fatalf("selector members collected in rules mode: sb=%v awg=%v", spec.SBTags, spec.AWGTags)
	}
	if tunnelCalls.Load() != 0 {
		t.Fatalf("TunnelTags called %d times in rules mode, want 0", tunnelCalls.Load())
	}
	if _, ok := s.lastDegradedWarn["office"]; ok {
		t.Fatalf("degradation state survived switch to general rules: %v", s.lastDegradedWarn)
	}
}

func TestGeneralRules_DegradationAndEmittableAreNoOps(t *testing.T) {
	if deg := degradationFor(GeneralRulesOutbound, nil, nil, []RouterOutboundInfo{{Tag: GeneralRulesOutbound}}, map[string]bool{"direct": true}); deg != nil {
		t.Fatalf("degradationFor(sentinel) = %+v, want nil", deg)
	}
	if !selectedTagEmittable(GeneralRulesOutbound, nil, nil) {
		t.Fatal("selectedTagEmittable(sentinel) = false, want true")
	}

	var tunnelCalls atomic.Int32
	sb := &fakeSingboxOperator{
		running: true,
		tagsHook: func() {
			tunnelCalls.Add(1)
		},
		availableTags: map[string]bool{"direct": true},
	}
	s := NewService(Deps{Store: NewStore(filepath.Join(t.TempDir(), "deviceproxy.json")), Singbox: sb})
	if deg := s.runtimeDegradation(context.Background(), GeneralRulesOutbound); deg != nil {
		t.Fatalf("runtimeDegradation(sentinel) = %+v, want nil", deg)
	}
	if tunnelCalls.Load() != 0 {
		t.Fatalf("runtimeDegradation(sentinel) queried tunnels %d times, want 0", tunnelCalls.Load())
	}
}

func TestService_SaveConfig_GeneralRules_AppliesSpecWithoutSelector(t *testing.T) {
	sb := &fakeSingboxOperator{running: true, tags: []string{"VLESS-RU"}}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	s := NewService(Deps{Store: store, Singbox: sb})

	cfg := Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: GeneralRulesOutbound,
	}
	if err := s.SaveConfig(context.Background(), cfg); err != nil {
		t.Fatalf("SaveConfig: %v", err)
	}
	if sb.lastSpec == nil {
		t.Fatal("ApplyDeviceProxy was not called")
	}
	if !sb.lastSpec.UseGeneralRules {
		t.Fatalf("spec.UseGeneralRules = false, want true")
	}
	if sb.lastSpec.SelectedTag != "" {
		t.Fatalf("spec.SelectedTag = %q, want empty", sb.lastSpec.SelectedTag)
	}
	if len(sb.lastSpec.SBTags) != 0 || len(sb.lastSpec.AWGTags) != 0 {
		t.Fatalf("selector members emitted in rules mode: sb=%v awg=%v", sb.lastSpec.SBTags, sb.lastSpec.AWGTags)
	}
	if got := store.Get().SelectedOutbound; got != GeneralRulesOutbound {
		t.Fatalf("persisted SelectedOutbound = %q, want sentinel", got)
	}
}

func TestService_SaveConfig_GeneralRules_DefaultOnly_SkipsReload(t *testing.T) {
	sb := &fakeSingboxOperator{running: true, tags: []string{"VLESS-RU"}}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	start := Config{Enabled: true, ListenAll: true, Port: 1099, SelectedOutbound: "direct"}
	if err := store.Save(start); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	next := start
	next.SelectedOutbound = GeneralRulesOutbound
	if err := s.SaveConfig(context.Background(), next); err != nil {
		t.Fatalf("SaveConfig: %v", err)
	}
	if sb.lastSpec != nil {
		t.Fatalf("reload path called for SelectedOutbound-only change")
	}
	if sb.lastSpecNR == nil || !sb.lastSpecNR.UseGeneralRules || sb.lastSpecNR.SelectedTag != "" {
		t.Fatalf("no-reload spec = %+v, want UseGeneralRules with empty SelectedTag", sb.lastSpecNR)
	}
}

func TestService_SaveInstance_GeneralRules(t *testing.T) {
	sb := &fakeSingboxOperator{running: true, tags: []string{"VLESS-RU"}}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	s := NewService(Deps{Store: store, Singbox: sb})

	in := Instance{
		ID:               "kids",
		Name:             "Kids",
		Enabled:          true,
		ListenAll:        true,
		Port:             1100,
		SelectedOutbound: GeneralRulesOutbound,
	}
	if err := s.SaveInstance(context.Background(), in); err != nil {
		t.Fatalf("SaveInstance: %v", err)
	}
	got, ok := findInstanceSpec(sb.lastInstanceSpecs, "kids")
	if !ok {
		t.Fatalf("kids spec missing in %+v", sb.lastInstanceSpecs)
	}
	if !got.UseGeneralRules || got.SelectedTag != "" {
		t.Fatalf("kids spec = %+v, want UseGeneralRules and empty SelectedTag", got)
	}
	if len(got.SBTags) != 0 || len(got.AWGTags) != 0 {
		t.Fatalf("kids selector members emitted in rules mode: sb=%v awg=%v", got.SBTags, got.AWGTags)
	}
}

func TestService_Reconcile_GeneralRulesKeepsInstance(t *testing.T) {
	sb := &fakeSingboxOperator{running: true, tags: []string{"VLESS-RU"}}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: GeneralRulesOutbound,
	}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	if err := s.Reconcile(context.Background()); err != nil {
		t.Fatalf("Reconcile: %v", err)
	}
	got := store.Get()
	if !got.Enabled || got.SelectedOutbound != GeneralRulesOutbound {
		t.Fatalf("rules-mode instance corrupted by Reconcile: %+v", got)
	}
	if len(sb.lastInstanceSpecs) != 1 || !sb.lastInstanceSpecs[0].UseGeneralRules || sb.lastInstanceSpecs[0].SelectedTag != "" {
		t.Fatalf("applied specs = %+v, want one UseGeneralRules spec", sb.lastInstanceSpecs)
	}
}

func TestService_GetRuntimeState_GeneralRules(t *testing.T) {
	sb := &fakeSingboxOperator{
		running:          true,
		runtimeActiveErr: errors.New("selector not found"),
	}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: GeneralRulesOutbound,
	}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	st := s.GetRuntimeState(context.Background())
	if !st.Alive {
		t.Fatalf("Alive = false, want true")
	}
	if st.DefaultTag != GeneralRulesOutbound {
		t.Fatalf("DefaultTag = %q, want sentinel", st.DefaultTag)
	}
	if st.ActiveTag != "" {
		t.Fatalf("ActiveTag = %q, want empty when selector is absent", st.ActiveTag)
	}
	if st.DegradedOutbound != "" || st.FallbackTag != "" {
		t.Fatalf("unexpected degradation for sentinel: %+v", st)
	}

	// До перезагрузки live-конфиг ещё может содержать старый селектор —
	// активный тег сохраняется, чтобы UI показал «сейчас: old».
	sb.runtimeActiveErr = nil
	sb.runtimeActive = "vpn-old"
	st = s.GetRuntimeState(context.Background())
	if st.ActiveTag != "vpn-old" {
		t.Fatalf("ActiveTag = %q, want preserved vpn-old before reload", st.ActiveTag)
	}
	if st.DefaultTag != GeneralRulesOutbound || st.DegradedOutbound != "" {
		t.Fatalf("runtime = %+v, want sentinel default without degradation", st)
	}
}

func TestService_GetInstanceRuntimeState_GeneralRules(t *testing.T) {
	sb := &fakeSingboxOperator{
		running:          true,
		runtimeActiveErr: errors.New("selector not found"),
	}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.SaveInstance(Instance{
		ID:               "kids",
		Name:             "Kids",
		Enabled:          true,
		ListenAll:        true,
		Port:             1100,
		SelectedOutbound: GeneralRulesOutbound,
	}); err != nil {
		t.Fatalf("SaveInstance: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	st, err := s.GetInstanceRuntimeState(context.Background(), "kids")
	if err != nil {
		t.Fatalf("GetInstanceRuntimeState: %v", err)
	}
	if !st.Alive || st.ActiveTag != "" || st.DefaultTag != GeneralRulesOutbound || st.DegradedOutbound != "" {
		t.Fatalf("instance runtime = %+v, want alive with sentinel default and empty active", st)
	}
}

func TestService_ForceApply_GeneralRulesSkipsSelector(t *testing.T) {
	sb := &fakeSingboxOperator{
		running:          true,
		runtimeActiveErr: errors.New("selector not found"),
	}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: GeneralRulesOutbound,
	}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	if err := s.ForceApply(context.Background()); err != nil {
		t.Fatalf("ForceApply: %v", err)
	}
	if sb.selectorGetCalls != 0 {
		t.Fatalf("GetSelectorActive called %d times in rules mode, want 0", sb.selectorGetCalls)
	}
	if sb.selectorSetCalls != 0 {
		t.Fatalf("SetSelectorDefault called %d times in rules mode, want 0", sb.selectorSetCalls)
	}
	if sb.lastSpec == nil || !sb.lastSpec.UseGeneralRules || sb.lastSpec.SelectedTag != "" {
		t.Fatalf("applied spec = %+v, want UseGeneralRules with empty SelectedTag", sb.lastSpec)
	}
	if got := store.Get().SelectedOutbound; got != GeneralRulesOutbound {
		t.Fatalf("persisted SelectedOutbound = %q, want sentinel", got)
	}
}

// Переход «по общим правилам» → фиксированный выход: в живом конфиге ещё
// нет селектора, поэтому ошибка GetSelectorActive не должна блокировать
// полный apply, который этот селектор пересоздаёт; SetSelectorDefault не
// зовём, пока селектора нет (иначе гонка с отложенным reload).
func TestService_ForceApply_RulesToFixed_ToleratesMissingSelector(t *testing.T) {
	sb := &fakeSingboxOperator{
		running:          true,
		runtimeActiveErr: errors.New("selector not found"),
	}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: "VLESS-RU",
	}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	if err := s.ForceApply(context.Background()); err != nil {
		t.Fatalf("ForceApply: %v", err)
	}
	if sb.selectorGetCalls != 1 {
		t.Fatalf("GetSelectorActive calls = %d, want 1", sb.selectorGetCalls)
	}
	if sb.lastSpec == nil || sb.lastSpec.UseGeneralRules || sb.lastSpec.SelectedTag != "VLESS-RU" {
		t.Fatalf("applied spec = %+v, want fixed VLESS-RU selector", sb.lastSpec)
	}
	if sb.selectorSetCalls != 0 {
		t.Fatalf("SetSelectorDefault called %d times without live selector, want 0", sb.selectorSetCalls)
	}
	if got := store.Get().SelectedOutbound; got != "VLESS-RU" {
		t.Fatalf("persisted SelectedOutbound = %q, want VLESS-RU", got)
	}
}

func TestService_ForceApply_FixedWithLiveSelector(t *testing.T) {
	sb := &fakeSingboxOperator{running: true, runtimeActive: "VLESS-RU"}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: "VLESS-RU",
	}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	if err := s.ForceApply(context.Background()); err != nil {
		t.Fatalf("ForceApply: %v", err)
	}
	if sb.selectorGetCalls != 1 {
		t.Fatalf("GetSelectorActive calls = %d, want 1", sb.selectorGetCalls)
	}
	if sb.selectorSetCalls != 1 || sb.lastSelector != "device-proxy-selector" || sb.lastMember != "VLESS-RU" {
		t.Fatalf("selector default not applied: calls=%d selector=%q member=%q", sb.selectorSetCalls, sb.lastSelector, sb.lastMember)
	}
}

func TestService_ForceApply_FixedWhenStoppedReturnsError(t *testing.T) {
	sb := &fakeSingboxOperator{running: false}
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{
		Enabled:          true,
		ListenAll:        true,
		Port:             1099,
		SelectedOutbound: "VLESS-RU",
	}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	s := NewService(Deps{Store: store, Singbox: sb})

	if err := s.ForceApply(context.Background()); err == nil {
		t.Fatal("ForceApply succeeded with stopped sing-box, want read-active error")
	}
	if sb.lastSpec != nil {
		t.Fatalf("ApplyDeviceProxy called despite read-active error: %+v", sb.lastSpec)
	}
}

func TestService_HasSelectorReference_GeneralRules(t *testing.T) {
	store := NewStore(filepath.Join(t.TempDir(), "deviceproxy.json"))
	if err := store.Save(Config{Enabled: true, ListenAll: true, Port: 1099, SelectedOutbound: GeneralRulesOutbound}); err != nil {
		t.Fatalf("store.Save: %v", err)
	}
	if err := store.SaveInstance(Instance{ID: "kids", Name: "Kids", Enabled: true, ListenAll: true, Port: 1100, SelectedOutbound: "vpn"}); err != nil {
		t.Fatalf("store.SaveInstance: %v", err)
	}
	s := NewService(Deps{Store: store})

	if s.HasSelectorReference(GeneralRulesOutbound) {
		t.Fatal("HasSelectorReference(sentinel) = true, want false")
	}
	if !s.HasSelectorReference("vpn") {
		t.Fatal("HasSelectorReference(vpn) = false, want true")
	}
}

func TestSingboxAdapter_GeneralRulesMapping(t *testing.T) {
	sbSpec := toSingboxSpec(ExternalSpec{
		Enabled:         true,
		ListenAddr:      "0.0.0.0",
		Port:            1099,
		UseGeneralRules: true,
	})
	if !sbSpec.UseGeneralRules || sbSpec.SelectedTag != "" {
		t.Fatalf("toSingboxSpec = %+v, want UseGeneralRules with empty SelectedTag", sbSpec)
	}
	instSpec := toSingboxInstanceSpec(ExternalInstanceSpec{
		ID:              "kids",
		Enabled:         true,
		ListenAddr:      "0.0.0.0",
		Port:            1100,
		UseGeneralRules: true,
	})
	if !instSpec.UseGeneralRules || instSpec.SelectedTag != "" {
		t.Fatalf("toSingboxInstanceSpec = %+v, want UseGeneralRules with empty SelectedTag", instSpec)
	}
}

func TestSingboxAdapter_ApplyDeviceProxy_GeneralRulesOmitsSelector(t *testing.T) {
	cfgDir := filepath.Join(t.TempDir(), "singbox", "config.d")
	orch := orchestrator.New(cfgDir, nil)
	if err := orch.Register(orchestrator.SlotMeta{Slot: orchestrator.SlotDeviceProxy, Filename: "12-deviceproxy.json"}); err != nil {
		t.Fatal(err)
	}
	adapter := NewSingboxAdapter(nil)
	adapter.SetOrch(orch)

	err := adapter.ApplyDeviceProxy(context.Background(), ExternalSpec{
		Enabled:         true,
		ListenAddr:      "0.0.0.0",
		Port:            1099,
		UseGeneralRules: true,
	})
	if err != nil {
		t.Fatalf("ApplyDeviceProxy: %v", err)
	}
	raw, err := os.ReadFile(filepath.Join(cfgDir, "12-deviceproxy.json"))
	if err != nil {
		t.Fatalf("read slot: %v", err)
	}
	if strings.Contains(string(raw), "device-proxy-selector") {
		t.Fatalf("rules-mode slot contains selector:\n%s", raw)
	}
	var doc struct {
		Route struct {
			Rules []map[string]any `json:"rules"`
		} `json:"route"`
	}
	if err := json.Unmarshal(raw, &doc); err != nil {
		t.Fatalf("unmarshal slot: %v", err)
	}
	if len(doc.Route.Rules) != 4 {
		t.Fatalf("rules-mode route rules = %d, want 4 guard rules: %s", len(doc.Route.Rules), raw)
	}
}
