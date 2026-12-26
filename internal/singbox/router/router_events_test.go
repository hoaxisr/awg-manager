package router

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

// Списки в событиях — те же, что отдаёт запрос: фронт кладёт их в тот же стор.
// Группы выходов без source и без подписок пропадали со страницы до перезагрузки.
func TestRouterEvents_CarryRequestedLists(t *testing.T) {
	svc, dir := newFakeIPTestService(t)
	svc.deps.SubscriptionComposites = NewSubscriptionCompositesAdapter(&fakeSubscriptionSource{tags: []string{"sub-40be7ea6"}})
	raw := `{"outbounds":[{"type":"selector","tag":"grp","outbounds":["old"]}],` +
		`"route":{"rules":[{"action":"route","domain_suffix":["a.b"],"outbound":"old"}]}}`
	if err := os.MkdirAll(filepath.Join(dir, "disabled"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "disabled", "20-router.json"), []byte(raw), 0o600); err != nil {
		t.Fatal(err)
	}
	drain := recordFakeIPEvents(t, svc)
	ctx := context.Background()

	for _, name := range []string{"rename", "outbounds", "rules", "rulesets"} {
		var err error
		if name == "rename" {
			err = svc.RenameExternalOutboundTag(ctx, "old", "new")
		} else {
			err = svc.withConfig(ctx, name, func(*RouterConfig) error { return nil })
		}
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		outbounds, err := svc.ListCompositeOutbounds(ctx)
		if err != nil || len(outbounds) != 2 || outbounds[0].Outbounds[0] != "new" {
			t.Fatalf("%s: список групп %+v, %v", name, outbounds, err)
		}
		rules, err := svc.ListRules(ctx)
		if err != nil || len(rules) == 0 {
			t.Fatalf("%s: правила %+v, %v", name, rules, err)
		}
		ruleSets, err := svc.ListRuleSets(ctx)
		if err != nil {
			t.Fatal(err)
		}
		want := map[string]any{
			"singbox-router:outbounds": outbounds,
			"singbox-router:rules":     rules,
			"singbox-router:rulesets":  ruleSets,
		}
		lists := 0
		for _, ev := range drain() {
			w, ok := want[ev.Type]
			if !ok {
				continue
			}
			lists++
			if !reflect.DeepEqual(ev.Data, w) {
				t.Errorf("%s: %s = %+v, запрос отдаёт %+v", name, ev.Type, ev.Data, w)
			}
		}
		if lists == 0 {
			t.Errorf("%s: списков в событиях нет", name)
		}
	}
}
