package router

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func assertJSONHasNoLabelKey(t *testing.T, path string) {
	t.Helper()
	raw, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return
		}
		t.Fatalf("read %s: %v", path, err)
	}
	var doc any
	if err := json.Unmarshal(raw, &doc); err != nil {
		t.Fatalf("unmarshal %s: %v", path, err)
	}
	var walk func(v any)
	walk = func(v any) {
		switch x := v.(type) {
		case map[string]any:
			if _, ok := x["label"]; ok {
				t.Fatalf("sing-box config %s must never contain non-standard \"label\" key:\n%s", path, string(raw))
			}
			for _, child := range x {
				walk(child)
			}
		case []any:
			for _, item := range x {
				walk(item)
			}
		}
	}
	walk(doc)
}

func TestSaveConfig_NeverWritesRuleLabels(t *testing.T) {
	path := filepath.Join(t.TempDir(), "20-router.json")
	cfg := NewEmptyConfig()
	cfg.Route.Rules = []Rule{
		{DomainSuffix: []string{"example.com"}, Action: "route", Outbound: "direct", Label: "Work"},
		{
			Type:     "logical",
			Mode:     "or",
			Label:    "Logical Label",
			Action:   "route",
			Outbound: "direct",
			Rules: []Rule{
				{DomainSuffix: []string{"a.example"}, Label: "Nested Label"},
				{IPCIDR: []string{"1.1.1.1/32"}},
			},
		},
	}
	cfg.DNS.Rules = []DNSRule{
		{DomainSuffix: []string{"example.com"}, Action: "route", Server: "dns-1", Label: "Work DNS"},
	}

	if err := SaveConfig(path, cfg); err != nil {
		t.Fatalf("SaveConfig: %v", err)
	}
	assertJSONHasNoLabelKey(t, path)

	// Caller's in-memory structs must not be mutated by SaveConfig.
	if cfg.Route.Rules[0].Label != "Work" {
		t.Fatalf("caller route label mutated: got %q", cfg.Route.Rules[0].Label)
	}
	if cfg.DNS.Rules[0].Label != "Work DNS" {
		t.Fatalf("caller dns label mutated: got %q", cfg.DNS.Rules[0].Label)
	}
}

func TestRuleLabels_CRUD_IndexShiftsAndPureSingboxJSON(t *testing.T) {
	svc, dir := newOrchedTestService(t)
	ctx := context.Background()

	// Seed three rules: two labeled, one unlabeled.
	if err := svc.AddRule(ctx, Rule{DomainSuffix: []string{"alpha.example"}, Action: "route", Outbound: "direct", Label: "  Alpha Rule  "}); err != nil {
		t.Fatalf("AddRule alpha: %v", err)
	}
	if err := svc.AddRule(ctx, Rule{DomainSuffix: []string{"beta.example"}, Action: "route", Outbound: "direct"}); err != nil {
		t.Fatalf("AddRule beta: %v", err)
	}
	if err := svc.AddRule(ctx, Rule{DomainSuffix: []string{"gamma.example"}, Action: "route", Outbound: "direct", Label: "Gamma\tRule"}); err != nil {
		t.Fatalf("AddRule gamma: %v", err)
	}

	assertJSONHasNoLabelKey(t, filepath.Join(dir, "pending", "20-router.json"))

	rules, err := svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules: %v", err)
	}
	if len(rules) != 3 {
		t.Fatalf("expected 3 rules, got %d", len(rules))
	}
	if rules[0].Label != "Alpha Rule" || rules[1].Label != "" || rules[2].Label != "Gamma Rule" {
		t.Fatalf("unexpected initial labels: [%q, %q, %q]", rules[0].Label, rules[1].Label, rules[2].Label)
	}

	// Move gamma (2) -> 0: order becomes [gamma, alpha, beta].
	if err := svc.MoveRule(ctx, 2, 0, &rules[2]); err != nil {
		t.Fatalf("MoveRule 2->0: %v", err)
	}
	rules, err = svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules after move: %v", err)
	}
	if rules[0].DomainSuffix[0] != "gamma.example" || rules[0].Label != "Gamma Rule" {
		t.Fatalf("index 0 after move: %+v", rules[0])
	}
	if rules[1].DomainSuffix[0] != "alpha.example" || rules[1].Label != "Alpha Rule" {
		t.Fatalf("index 1 after move: %+v", rules[1])
	}
	if rules[2].DomainSuffix[0] != "beta.example" || rules[2].Label != "" {
		t.Fatalf("index 2 after move: %+v", rules[2])
	}

	// Move gamma (0) -> 2: order becomes [alpha, beta, gamma].
	if err := svc.MoveRule(ctx, 0, 2, &rules[0]); err != nil {
		t.Fatalf("MoveRule 0->2: %v", err)
	}
	rules, err = svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules after move down: %v", err)
	}
	if rules[0].Label != "Alpha Rule" || rules[1].Label != "" || rules[2].Label != "Gamma Rule" {
		t.Fatalf("labels after move down: [%q, %q, %q]", rules[0].Label, rules[1].Label, rules[2].Label)
	}

	// BulkSetRuleOutbound must preserve labels.
	if err := svc.BulkSetRuleOutbound(ctx, []int{0, 2}, "direct", []Rule{rules[0], rules[2]}); err != nil {
		t.Fatalf("BulkSetRuleOutbound: %v", err)
	}
	rules, err = svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules after bulk: %v", err)
	}
	if rules[0].Label != "Alpha Rule" || rules[2].Label != "Gamma Rule" {
		t.Fatalf("labels lost on bulk outbound: [%q, %q]", rules[0].Label, rules[2].Label)
	}

	// UpdateRule: rename index 0, clear label on index 2.
	upd0 := rules[0]
	upd0.Label = "Alpha Renamed"
	if err := svc.UpdateRule(ctx, 0, upd0, &rules[0]); err != nil {
		t.Fatalf("UpdateRule rename: %v", err)
	}
	rules, _ = svc.ListRules(ctx)
	upd2 := rules[2]
	upd2.Label = "   "
	if err := svc.UpdateRule(ctx, 2, upd2, &rules[2]); err != nil {
		t.Fatalf("UpdateRule clear: %v", err)
	}
	rules, _ = svc.ListRules(ctx)
	if rules[0].Label != "Alpha Renamed" || rules[2].Label != "" {
		t.Fatalf("labels after update/clear: [%q, %q]", rules[0].Label, rules[2].Label)
	}

	// DeleteRule at index 0: remaining rules shift down, add label on new index 1 first.
	upd1 := rules[1]
	upd1.Label = "Beta Labeled"
	if err := svc.UpdateRule(ctx, 1, upd1, &rules[1]); err != nil {
		t.Fatalf("UpdateRule beta: %v", err)
	}
	rules, _ = svc.ListRules(ctx)
	if err := svc.DeleteRule(ctx, 0, &rules[0]); err != nil {
		t.Fatalf("DeleteRule 0: %v", err)
	}
	rules, err = svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules after delete: %v", err)
	}
	if len(rules) != 2 {
		t.Fatalf("expected 2 rules after delete, got %d", len(rules))
	}
	if rules[0].DomainSuffix[0] != "beta.example" || rules[0].Label != "Beta Labeled" {
		t.Fatalf("index 0 after delete: %+v", rules[0])
	}
	if rules[1].DomainSuffix[0] != "gamma.example" || rules[1].Label != "" {
		t.Fatalf("index 1 after delete: %+v", rules[1])
	}

	// Apply and verify active 20-router.json stays pure sing-box JSON.
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging: res=%+v err=%v", res, err)
	}
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "20-router.json"))
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "disabled", "20-router.json"))
}

func TestRuleLabels_StagingApplyAndDiscard(t *testing.T) {
	svc, dir := newOrchedTestService(t)
	ctx := context.Background()

	// Stage and apply initial labeled rule.
	if err := svc.AddRule(ctx, Rule{
		DomainSuffix: []string{"work.example"},
		Action:       "route",
		Outbound:     "direct",
		Label:        "Initial Label",
	}); err != nil {
		t.Fatalf("AddRule: %v", err)
	}
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging initial: res=%+v err=%v", res, err)
	}
	if _, err := os.Stat(pendingRuleLabelsPath(dir, orchestrator.SlotRouter)); !os.IsNotExist(err) {
		t.Fatalf("pending sidecar should be removed after apply, stat err=%v", err)
	}
	if _, err := os.Stat(appliedRuleLabelsPath(dir, orchestrator.SlotRouter)); err != nil {
		t.Fatalf("applied sidecar should exist after apply: %v", err)
	}

	// Edit ONLY the label (20-router.json bytes are identical to applied).
	rules, _ := svc.ListRules(ctx)
	renamed := rules[0]
	renamed.Label = "Draft Label"
	if err := svc.UpdateRule(ctx, 0, renamed, &rules[0]); err != nil {
		t.Fatalf("UpdateRule label-only: %v", err)
	}
	if !svc.StagingStatus(ctx).HasDraft {
		t.Fatalf("expected staging draft for label-only edit")
	}
	rules, _ = svc.ListRules(ctx)
	if rules[0].Label != "Draft Label" {
		t.Fatalf("effective label while staged: got %q, want %q", rules[0].Label, "Draft Label")
	}

	// DiscardStaging must revert the label back to applied.
	if err := svc.DiscardStaging(ctx); err != nil {
		t.Fatalf("DiscardStaging: %v", err)
	}
	if svc.StagingStatus(ctx).HasDraft {
		t.Fatalf("expected no draft after discard")
	}
	rules, _ = svc.ListRules(ctx)
	if rules[0].Label != "Initial Label" {
		t.Fatalf("label after discard: got %q, want %q", rules[0].Label, "Initial Label")
	}

	// Edit label again, then edit it back to exact applied value -> phantom draft discarded.
	renamed2 := rules[0]
	renamed2.Label = "Temporary"
	if err := svc.UpdateRule(ctx, 0, renamed2, &rules[0]); err != nil {
		t.Fatalf("UpdateRule temporary: %v", err)
	}
	if !svc.StagingStatus(ctx).HasDraft {
		t.Fatalf("expected draft after temporary rename")
	}
	rules, _ = svc.ListRules(ctx)
	reverted := rules[0]
	reverted.Label = "Initial Label"
	if err := svc.UpdateRule(ctx, 0, reverted, &rules[0]); err != nil {
		t.Fatalf("UpdateRule revert: %v", err)
	}
	if svc.StagingStatus(ctx).HasDraft {
		t.Fatalf("expected phantom draft to be discarded when reverted to applied state")
	}

	// Clear label in draft and apply -> applied sidecar cleaned up.
	rules, _ = svc.ListRules(ctx)
	cleared := rules[0]
	cleared.Label = ""
	if err := svc.UpdateRule(ctx, 0, cleared, &rules[0]); err != nil {
		t.Fatalf("UpdateRule clear: %v", err)
	}
	rules, _ = svc.ListRules(ctx)
	if rules[0].Label != "" {
		t.Fatalf("staged cleared label should be empty, got %q", rules[0].Label)
	}
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging clear: res=%+v err=%v", res, err)
	}
	rules, _ = svc.ListRules(ctx)
	if rules[0].Label != "" {
		t.Fatalf("applied cleared label should be empty, got %q", rules[0].Label)
	}
	if _, err := os.Stat(appliedRuleLabelsPath(dir, orchestrator.SlotRouter)); !os.IsNotExist(err) {
		t.Fatalf("applied sidecar should be removed when empty, stat err=%v", err)
	}
}

func TestRuleLabels_DNSRulesAndStaging(t *testing.T) {
	svc, dir := newOrchedTestService(t)
	ctx := context.Background()

	if err := svc.AddDNSServer(ctx, DNSServer{Tag: "cf", Type: "udp", Server: "1.1.1.1"}); err != nil {
		t.Fatalf("AddDNSServer: %v", err)
	}
	if err := svc.AddDNSRule(ctx, DNSRule{DomainSuffix: []string{"one.example"}, Action: "route", Server: "cf", Label: "DNS One"}); err != nil {
		t.Fatalf("AddDNSRule 1: %v", err)
	}
	if err := svc.AddDNSRule(ctx, DNSRule{DomainSuffix: []string{"two.example"}, Action: "route", Server: "cf", Label: "DNS Two"}); err != nil {
		t.Fatalf("AddDNSRule 2: %v", err)
	}
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging: res=%+v err=%v", res, err)
	}
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "20-router.json"))
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "disabled", "20-router.json"))

	// Move DNS rule 1 -> 0 in draft.
	dnsRules, err := svc.ListDNSRules(ctx)
	if err != nil {
		t.Fatalf("ListDNSRules: %v", err)
	}
	if len(dnsRules) != 2 || dnsRules[0].Label != "DNS One" || dnsRules[1].Label != "DNS Two" {
		t.Fatalf("initial dns rules: %+v", dnsRules)
	}
	if err := svc.MoveDNSRule(ctx, 1, 0, &dnsRules[1]); err != nil {
		t.Fatalf("MoveDNSRule: %v", err)
	}
	dnsRules, _ = svc.ListDNSRules(ctx)
	if dnsRules[0].Label != "DNS Two" || dnsRules[1].Label != "DNS One" {
		t.Fatalf("dns rules after move: [%q, %q]", dnsRules[0].Label, dnsRules[1].Label)
	}

	// Discard reverts DNS rule order and labels.
	if err := svc.DiscardStaging(ctx); err != nil {
		t.Fatalf("DiscardStaging: %v", err)
	}
	dnsRules, _ = svc.ListDNSRules(ctx)
	if dnsRules[0].Label != "DNS One" || dnsRules[1].Label != "DNS Two" {
		t.Fatalf("dns rules after discard: [%q, %q]", dnsRules[0].Label, dnsRules[1].Label)
	}

	// Delete DNS rule 0 and apply -> rule 1 shifts to 0 with its label.
	if err := svc.DeleteDNSRule(ctx, 0, &dnsRules[0]); err != nil {
		t.Fatalf("DeleteDNSRule: %v", err)
	}
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging delete: res=%+v err=%v", res, err)
	}
	dnsRules, _ = svc.ListDNSRules(ctx)
	if len(dnsRules) != 1 || dnsRules[0].DomainSuffix[0] != "two.example" || dnsRules[0].Label != "DNS Two" {
		t.Fatalf("dns rules after delete+apply: %+v", dnsRules)
	}
}

func TestRuleLabels_AutolistOwnerAndLogicalNormalize(t *testing.T) {
	svc, _ := newOrchedTestService(t)
	ctx := context.Background()

	// Seed a remote rule_set so normalizeAddressOrRule rewrites rule_set + domain_suffix into logical(or).
	if err := svc.AddRuleSet(ctx, RuleSet{
		Tag:  "rs-work",
		Type: "remote",
		URL:  "https://example.com/work.srs",
	}); err != nil {
		t.Fatalf("AddRuleSet: %v", err)
	}
	// Add autolist owner rule first.
	if err := svc.AddRule(ctx, Rule{RuleSet: []string{"awgm-autolist"}, Action: "route", Outbound: "direct"}); err != nil {
		t.Fatalf("AddRule autolist: %v", err)
	}
	// Add labeled user rule with rule_set + domain_suffix: AddRule swaps it above autolist owner
	// and normalizes it into logical(or).
	if err := svc.AddRule(ctx, Rule{
		RuleSet:      []string{"rs-work"},
		DomainSuffix: []string{"corp.example"},
		Action:       "route",
		Outbound:     "direct",
		Label:        "Corporate Hybrid",
	}); err != nil {
		t.Fatalf("AddRule hybrid: %v", err)
	}

	rules, err := svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules: %v", err)
	}
	if len(rules) != 2 {
		t.Fatalf("expected 2 rules, got %d", len(rules))
	}
	if rules[0].Type != "logical" || rules[0].Label != "Corporate Hybrid" {
		t.Fatalf("expected normalized logical rule with label at 0, got %+v", rules[0])
	}
	if !isAutolistOwnerRule(rules[1]) || rules[1].Label != "" {
		t.Fatalf("expected unlabeled autolist owner at 1, got %+v", rules[1])
	}

	// Force-deleting rs-work collapses logical(or) down to its domain_suffix branch, keeping the label.
	if err := svc.DeleteRuleSet(ctx, "rs-work", true); err != nil {
		t.Fatalf("DeleteRuleSet force: %v", err)
	}
	rules, _ = svc.ListRules(ctx)
	if rules[0].Type != "" || len(rules[0].DomainSuffix) != 1 || rules[0].Label != "Corporate Hybrid" {
		t.Fatalf("expected collapsed rule to preserve label, got %+v", rules[0])
	}
}

func TestRuleLabels_SyncDraftSniffShiftsPendingLabels(t *testing.T) {
	svc, _ := newOrchedTestService(t)
	ctx := context.Background()

	// Start with sniffer disabled in settings, apply one labeled user rule at index 0.
	if err := svc.deps.Settings.Update(func(cur *storage.Settings) error {
		cur.SingboxRouter.SnifferEnabled = false
		return nil
	}); err != nil {
		t.Fatalf("update settings: %v", err)
	}
	if err := svc.AddRule(ctx, Rule{DomainSuffix: []string{"a.example"}, Action: "route", Outbound: "direct", Label: "Rule A"}); err != nil {
		t.Fatalf("AddRule A: %v", err)
	}
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging initial: res=%+v err=%v", res, err)
	}

	// Stage a second labeled rule at index 1 while sniffer is still off.
	if err := svc.AddRule(ctx, Rule{DomainSuffix: []string{"b.example"}, Action: "route", Outbound: "direct", Label: "Rule B"}); err != nil {
		t.Fatalf("AddRule B: %v", err)
	}

	// Enable sniffer in settings before ApplyStaging -> syncDraftSniffRule prepends sniff at index 0.
	if err := svc.deps.Settings.Update(func(cur *storage.Settings) error {
		cur.SingboxRouter.SnifferEnabled = true
		return nil
	}); err != nil {
		t.Fatalf("enable sniffer: %v", err)
	}
	if res, err := svc.ApplyStaging(ctx); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging with sniff: res=%+v err=%v", res, err)
	}

	rules, err := svc.ListRules(ctx)
	if err != nil {
		t.Fatalf("ListRules: %v", err)
	}
	if len(rules) != 3 || rules[0].Action != "sniff" || rules[0].Label != "" {
		t.Fatalf("expected sniff at 0, got %+v", rules)
	}
	if rules[1].DomainSuffix[0] != "a.example" || rules[1].Label != "Rule A" {
		t.Fatalf("expected Rule A shifted to 1, got %+v", rules[1])
	}
	if rules[2].DomainSuffix[0] != "b.example" || rules[2].Label != "Rule B" {
		t.Fatalf("expected Rule B shifted to 2, got %+v", rules[2])
	}
}

func TestRuleLabels_FakeIPSlotPersistence(t *testing.T) {
	svc, dir := newOrchedTestService(t)
	ctx := context.Background()
	provisionFakeIP(t, svc)
	if err := svc.deps.Orch.SetEnabled(orchestrator.SlotFakeIP, true); err != nil {
		t.Fatalf("SetEnabled SlotFakeIP: %v", err)
	}

	if err := svc.FakeIPAddRule(ctx, Rule{DomainSuffix: []string{"fake1.example"}, Action: "route", Outbound: "direct", Label: "Fake One"}); err != nil {
		t.Fatalf("FakeIPAddRule 1: %v", err)
	}
	if err := svc.FakeIPAddRule(ctx, Rule{DomainSuffix: []string{"fake2.example"}, Action: "route", Outbound: "direct", Label: "Fake Two"}); err != nil {
		t.Fatalf("FakeIPAddRule 2: %v", err)
	}
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "21-fakeip.json"))
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "disabled", "21-fakeip.json"))

	rules, err := svc.FakeIPListRules(ctx)
	if err != nil {
		t.Fatalf("FakeIPListRules: %v", err)
	}
	idx1, idx2 := -1, -1
	for i, r := range rules {
		if len(r.DomainSuffix) == 1 && r.DomainSuffix[0] == "fake1.example" {
			idx1 = i
		}
		if len(r.DomainSuffix) == 1 && r.DomainSuffix[0] == "fake2.example" {
			idx2 = i
		}
	}
	if idx1 < 0 || idx2 < 0 {
		t.Fatalf("fakeip rules not found: %+v", rules)
	}
	if rules[idx1].Label != "Fake One" || rules[idx2].Label != "Fake Two" {
		t.Fatalf("unexpected fakeip labels: %q, %q", rules[idx1].Label, rules[idx2].Label)
	}

	// Label-only update in FakeIP slot must persist even though 21-fakeip.json bytes don't change.
	upd := rules[idx1]
	upd.Label = "Fake One Renamed"
	if err := svc.FakeIPUpdateRule(ctx, idx1, upd, &rules[idx1]); err != nil {
		t.Fatalf("FakeIPUpdateRule label-only: %v", err)
	}
	rules, _ = svc.FakeIPListRules(ctx)
	if rules[idx1].Label != "Fake One Renamed" {
		t.Fatalf("fakeip label-only update did not persist: got %q", rules[idx1].Label)
	}
	assertJSONHasNoLabelKey(t, filepath.Join(dir, "21-fakeip.json"))
}

func TestRuleLabels_ValidationAndSystemRuleGuard(t *testing.T) {
	cfg := NewEmptyConfig()
	tooLong := strings.Repeat("a", maxRuleLabelRunes+1)
	if err := cfg.AddRule(Rule{DomainSuffix: []string{"example.com"}, Action: "route", Outbound: "direct", Label: tooLong}); err == nil {
		t.Fatalf("expected error for label longer than %d runes", maxRuleLabelRunes)
	}
	if err := cfg.AddRule(Rule{Action: "sniff", Label: "Should Be Ignored"}); err != nil {
		t.Fatalf("AddRule sniff: %v", err)
	}
	if cfg.Route.Rules[0].Label != "" {
		t.Fatalf("system rule label should be stripped, got %q", cfg.Route.Rules[0].Label)
	}
}
