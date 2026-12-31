package router

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func siteRule(site, label string) Rule {
	return Rule{DomainSuffix: []string{site}, Action: "route", Outbound: "direct", Label: label}
}

func must(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func applyDraft(t *testing.T, svc *ServiceImpl) {
	t.Helper()
	if res, err := svc.ApplyStaging(context.Background()); err != nil || !res.Ok() {
		t.Fatalf("ApplyStaging: %+v, %v", res, err)
	}
}

func labelsOf(rules []Rule) []string {
	out := []string{}
	for _, r := range rules {
		site := r.Action
		if len(r.DomainSuffix) > 0 {
			site = r.DomainSuffix[0]
		}
		out = append(out, site+"="+r.Label)
	}
	return out
}

// wantLabels — список правил, каким его видит панель: «сайт=название».
func wantLabels(t *testing.T, svc *ServiceImpl, want ...string) []Rule {
	t.Helper()
	rules, err := svc.ListRules(context.Background())
	must(t, err)
	if got := labelsOf(rules); !slices.Equal(got, want) {
		t.Fatalf("правила и названия:\n получено %q\n ожидалось %q", got, want)
	}
	return rules
}

// namedService — применённый конфиг с двумя названными правилами; path — его
// файл (слот в тестах выключен).
func namedService(t *testing.T) (svc *ServiceImpl, dir, path string) {
	t.Helper()
	svc, dir = newOrchedTestService(t)
	must(t, svc.AddRule(context.Background(), siteRule("bank.example", " Мой \t Банк ")))
	must(t, svc.AddRule(context.Background(), siteRule("torrent.example", "Торренты")))
	applyDraft(t, svc)
	return svc, dir, filepath.Join(dir, "disabled", "20-router.json")
}

func labelsFile(dir string) string {
	return filepath.Join(dir, "rule-labels", string(orchestrator.SlotRouter)+".json")
}

func readFile(t *testing.T, path string) []byte {
	t.Helper()
	data, err := os.ReadFile(path)
	must(t, err)
	return data
}

// editRules правит route.rules файла конфига руками, мимо панели.
func editRules(t *testing.T, path string, edit func([]any) []any) {
	t.Helper()
	var doc map[string]any
	must(t, json.Unmarshal(readFile(t, path), &doc))
	route := doc["route"].(map[string]any)
	route["rules"] = edit(route["rules"].([]any))
	data, err := json.Marshal(doc)
	must(t, err)
	must(t, os.WriteFile(path, data, 0o644))
}

func TestRuleLabels_NeverInSingboxConfig(t *testing.T) {
	cfg := NewEmptyConfig()
	nested := siteRule("a.example", "внутри")
	cfg.Route.Rules = []Rule{
		siteRule("b.example", "Работа"),
		{Type: "logical", Mode: "or", Action: "reject", Label: "Снаружи", Rules: []Rule{nested}},
	}
	cfg.DNS.Rules = []DNSRule{{DomainSuffix: []string{"b.example"}, Server: "cf", Label: "DNS"}}
	data, err := json.MarshalIndent(cfg, "", "  ")
	must(t, err)
	if strings.Contains(string(data), "label") {
		t.Fatalf("sing-box отвергнет поле label:\n%s", data)
	}
	if cfg.Route.Rules[0].Label != "Работа" || cfg.Route.Rules[1].Rules[0].Label != "внутри" || cfg.DNS.Rules[0].Label != "DNS" {
		t.Fatal("запись испортила названия у вызывающего")
	}
}

func TestRuleLabels_FollowPanelEdits(t *testing.T) {
	svc, dir, path := namedService(t)
	ctx := context.Background()
	rules := wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Торренты")

	must(t, svc.AddRule(ctx, siteRule("plain.example", "")))
	must(t, svc.MoveRule(ctx, 1, 0, &rules[1]))
	wantLabels(t, svc, "torrent.example=Торренты", "bank.example=Мой Банк", "plain.example=")

	must(t, svc.AddCompositeOutbound(ctx, Outbound{Type: "selector", Tag: "vpn", Outbounds: []string{"direct"}}))
	must(t, svc.BulkSetRuleOutbound(ctx, []int{0, 1}, "vpn", nil))
	edited := wantLabels(t, svc, "torrent.example=Торренты", "bank.example=Мой Банк", "plain.example=")[1]
	edited.DomainSuffix = []string{"bank2.example"}
	must(t, svc.UpdateRule(ctx, 1, edited, nil))
	wantLabels(t, svc, "torrent.example=Торренты", "bank2.example=Мой Банк", "plain.example=")

	must(t, svc.DeleteRule(ctx, 0, nil))
	applyDraft(t, svc)
	wantLabels(t, svc, "bank2.example=Мой Банк", "plain.example=")
	if strings.Contains(string(readFile(t, path)), "label") {
		t.Fatal("название попало в конфиг sing-box")
	}

	// Название сняли — его нет; прежние отпечатки файл не копит.
	must(t, svc.UpdateRule(ctx, 1, siteRule("plain.example", "Прочее"), nil))
	edited.Label = "  "
	must(t, svc.UpdateRule(ctx, 0, edited, nil))
	wantLabels(t, svc, "bank2.example=", "plain.example=Прочее")
	var saved map[string]string
	must(t, json.Unmarshal(readFile(t, labelsFile(dir)), &saved))
	if len(saved) != 1 {
		t.Fatalf("лишние названия в файле: %v", saved)
	}
}

func TestRuleLabels_DraftDiscardKeepsAppliedName(t *testing.T) {
	svc, _, _ := namedService(t)
	ctx := context.Background()
	must(t, svc.UpdateRule(ctx, 0, siteRule("casino.example", "Казино"), nil))
	wantLabels(t, svc, "casino.example=Казино", "torrent.example=Торренты")
	must(t, svc.DiscardStaging(ctx))
	wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Торренты")

	// Одно название — не правка маршрутизации: действует сразу, без черновика.
	must(t, svc.UpdateRule(ctx, 0, siteRule("bank.example", "Сбережения"), nil))
	if svc.StagingStatus(ctx).HasDraft {
		t.Fatal("смена названия подняла черновик")
	}
	wantLabels(t, svc, "bank.example=Сбережения", "torrent.example=Торренты")
}

func TestRuleLabels_HandEditedConfigNeverGetsForeignName(t *testing.T) {
	other := map[string]any{"domain_suffix": []any{"other.example"}, "action": "route", "outbound": "direct"}
	// rules[0] — служебное правило mDNS, оно есть только на диске.
	for name, tc := range map[string]struct {
		edit func([]any) []any
		want []string
	}{
		"вставка":  {func(r []any) []any { return slices.Insert(r, 1, any(other)) }, []string{"other.example=", "bank.example=Мой Банк", "torrent.example=Торренты"}},
		"удаление": {func(r []any) []any { return slices.Delete(r, 1, 2) }, []string{"torrent.example=Торренты"}},
		"замена":   {func(r []any) []any { r[1] = other; return r }, []string{"other.example=", "torrent.example=Торренты"}},
		"повтор":   {func(r []any) []any { return append(r, r[1]) }, []string{"bank.example=", "torrent.example=Торренты", "bank.example="}},
	} {
		t.Run(name, func(t *testing.T) {
			svc, _, path := namedService(t)
			editRules(t, path, tc.edit)
			wantLabels(t, svc, tc.want...)
			// И следующая правка из панели чужого не закрепляет.
			must(t, svc.AddRule(context.Background(), siteRule("new.example", "")))
			wantLabels(t, svc, append(tc.want, "new.example=")...)
		})
	}
}

func TestRuleLabels_OneFileFromBackup(t *testing.T) {
	svc, dir, path := namedService(t)
	ctx := context.Background()
	oldConfig, oldLabels := readFile(t, path), readFile(t, labelsFile(dir))
	must(t, svc.UpdateRule(ctx, 0, siteRule("casino.example", "Казино"), nil))
	applyDraft(t, svc)
	newConfig := readFile(t, path)

	// Он же — обрыв после записи названий, до записи конфига.
	must(t, os.WriteFile(path, oldConfig, 0o644))
	wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Торренты")

	must(t, os.WriteFile(path, newConfig, 0o644))
	must(t, os.WriteFile(labelsFile(dir), oldLabels, 0o644))
	wantLabels(t, svc, "casino.example=", "torrent.example=Торренты")
}

func TestRuleLabels_IdenticalRules(t *testing.T) {
	svc, _, path := namedService(t)
	ctx := context.Background()
	must(t, svc.AddRule(ctx, siteRule("bank.example", "Запасной")))
	wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Торренты", "bank.example=Запасной")
	applyDraft(t, svc)
	must(t, svc.MoveRule(ctx, 2, 0, nil))
	applyDraft(t, svc)
	wantLabels(t, svc, "bank.example=Запасной", "bank.example=Мой Банк", "torrent.example=Торренты")
	editRules(t, path, func(r []any) []any { return slices.Delete(r, 1, 2) })
	wantLabels(t, svc, "bank.example=", "torrent.example=Торренты")
}

func TestRuleLabels_SnifferAndServiceRules(t *testing.T) {
	svc, _, path := namedService(t)
	ctx := context.Background()
	setSniffer := func(on bool) {
		must(t, svc.deps.Settings.Update(func(cur *storage.Settings) error {
			cur.SingboxRouter.SnifferEnabled = on
			return nil
		}))
	}
	// Три набора с разными выходами загрузки — три служебных правила в начале.
	for _, tag := range []string{"v1", "v2", "v3"} {
		must(t, svc.AddCompositeOutbound(ctx, Outbound{Type: "selector", Tag: tag, Outbounds: []string{"direct"}}))
		must(t, svc.AddRuleSet(ctx, RuleSet{Tag: "rs-" + tag, URL: "https://example.com/" + tag + ".srs", DownloadDetour: tag}))
	}
	setSniffer(true)
	applyDraft(t, svc)
	if n := strings.Count(string(readFile(t, path)), "auth_user"); n != 3 {
		t.Fatalf("служебных правил %d, а не 3", n)
	}
	wantLabels(t, svc, "sniff=", "bank.example=Мой Банк", "torrent.example=Торренты")
	must(t, svc.AddRule(ctx, siteRule("new.example", "Новое")))
	setSniffer(false)
	applyDraft(t, svc)
	wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Торренты", "new.example=Новое")
}

func TestRuleLabels_OutboundRenameKeepsNames(t *testing.T) {
	svc, dir, path := namedService(t)
	ctx := context.Background()
	must(t, svc.UpdateRule(ctx, 0, Rule{DomainSuffix: []string{"bank.example"}, Outbound: "tun-old", Label: "Мой Банк"}, nil))
	// Туннеля tun-old в тесте нет, и применение его отвергло бы.
	must(t, os.Rename(filepath.Join(dir, "pending", "20-router.json"), path))
	must(t, svc.UpdateRule(ctx, 1, Rule{DomainSuffix: []string{"torrent.example"}, Outbound: "tun-old", Label: "Раздачи"}, nil))

	must(t, svc.RenameExternalOutboundTag(ctx, "tun-old", "tun-new"))
	if rules := wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Раздачи"); rules[0].Outbound != "tun-new" {
		t.Fatalf("ссылка не переписана: %+v", rules[0])
	}
	must(t, svc.DiscardStaging(ctx))
	wantLabels(t, svc, "bank.example=Мой Банк", "torrent.example=Торренты")
}

func TestApplyPreset_Label(t *testing.T) {
	cfg := NewEmptyConfig()
	preset := Preset{RuleSets: []RuleRef{{Tag: "yt", URL: "https://example.com/yt.srs"}}, Rules: []RuleLink{{RuleSetRef: "yt", ActionTarget: "tunnel"}}}
	must(t, ApplyPresetToConfig(cfg, preset, "vpn", " Видео "))
	if got := cfg.Route.Rules[0].Label; got != "Видео" {
		t.Fatalf("название правила из каталога: %q", got)
	}
}

func TestReplaceUserRule_KeepsLabel(t *testing.T) {
	svc, _, _ := namedService(t)
	must(t, svc.ReplaceUserRule(context.Background(), 0, siteRule("bank2.example", ""), nil))
	wantLabels(t, svc, "bank2.example=Мой Банк", "torrent.example=Торренты")
}

func TestRuleLabels_BrokenFile(t *testing.T) {
	ctx := context.Background()
	// Файл битый либо не пишется (на месте каталога — файл).
	for name, breakFile := range map[string]func(dir string) string{
		"повреждён": func(dir string) string { return labelsFile(dir) },
		"не пишется": func(dir string) string {
			must(t, os.RemoveAll(filepath.Join(dir, "rule-labels")))
			return filepath.Join(dir, "rule-labels")
		},
	} {
		t.Run(name, func(t *testing.T) {
			svc, dir, _ := namedService(t)
			broken := breakFile(dir)
			must(t, os.WriteFile(broken, []byte("{битый"), 0o644))

			// Название записать некуда — отказ всей правки, конфиг не тронут.
			if err := svc.UpdateRule(ctx, 0, siteRule("casino.example", "Казино"), nil); err == nil || !strings.Contains(err.Error(), "названи") {
				t.Fatalf("ожидался отказ с причиной, получено %v", err)
			}
			if svc.StagingStatus(ctx).HasDraft {
				t.Fatal("отказ, а черновик записан")
			}
			// Маршрутизацию без названий он не держит, и файл цел.
			must(t, svc.UpdateRule(ctx, 0, siteRule("casino.example", ""), nil))
			applyDraft(t, svc)
			wantLabels(t, svc, "casino.example=", "torrent.example=")
			if got := string(readFile(t, broken)); got != "{битый" {
				t.Fatalf("файл названий затёрт: %q", got)
			}
		})
	}
}

func TestRuleLabels_DNSRules(t *testing.T) {
	svc, _ := newOrchedTestService(t)
	ctx := context.Background()
	must(t, svc.AddRuleSet(ctx, RuleSet{Tag: "geo", URL: "https://example.com/geo.srs"}))
	must(t, svc.AddDNSServer(ctx, DNSServer{Tag: "cf", Type: "udp", Server: "1.1.1.1"}))
	must(t, svc.AddDNSRule(ctx, DNSRule{RuleSet: []string{"geo"}, Server: "cf", Label: " По  списку "}))
	must(t, svc.AddDNSRule(ctx, DNSRule{DomainSuffix: []string{"two.example"}, Server: "cf", Label: "Второе"}))
	must(t, svc.MoveDNSRule(ctx, 1, 0, nil))
	applyDraft(t, svc)
	rules, err := svc.ListDNSRules(ctx)
	must(t, err)
	if rules[0].Label != "Второе" || rules[1].Label != "По списку" {
		t.Fatalf("названия DNS-правил: %q, %q", rules[0].Label, rules[1].Label)
	}
}

func TestRuleLabels_FakeIP(t *testing.T) {
	svc, dir := newOrchedTestService(t)
	ctx := context.Background()
	provisionFakeIP(t, svc)
	must(t, svc.deps.Orch.SetEnabled(orchestrator.SlotFakeIP, true))
	must(t, svc.FakeIPAddRule(ctx, siteRule("one.example", "Первое")))
	last := func() (int, Rule) {
		rules, err := svc.FakeIPListRules(ctx)
		must(t, err)
		return len(rules) - 1, rules[len(rules)-1]
	}
	i, rule := last()
	if rule.Label != "Первое" {
		t.Fatalf("название не сохранено: %+v", rule)
	}
	rule.Label = "Другое"
	must(t, svc.FakeIPUpdateRule(ctx, i, rule, nil))
	if _, rule = last(); rule.Label != "Другое" {
		t.Fatalf("название без правки конфига не сохранено: %+v", rule)
	}
	if strings.Contains(string(readFile(t, filepath.Join(dir, "21-fakeip.json"))), "label") {
		t.Fatal("название попало в конфиг sing-box")
	}
}

// Лечение слота перечитывает и переписывает его само, без правки из панели.
func TestRuleLabels_SurviveSlotHeal(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)
	ctx := context.Background()
	must(t, h.svc.FakeIPAddRule(ctx, siteRule("one.example", "Первое")))
	path := filepath.Join(h.dir, "21-fakeip.json")
	wantHealed := func(what string, before []byte) {
		t.Helper()
		if string(readFile(t, path)) == string(before) {
			t.Fatalf("%s: слот не переписан, проверять нечего", what)
		}
		rules, err := h.svc.FakeIPListRules(ctx)
		must(t, err)
		if !slices.Contains(labelsOf(rules), "one.example=Первое") {
			t.Fatalf("%s: название потеряно: %q", what, labelsOf(rules))
		}
	}

	all, err := h.store.Load()
	must(t, err)
	sr, err := NormalizeSingboxRouterSettings(all.SingboxRouter)
	must(t, err)
	sr.UDPNATMax = 777
	before := readFile(t, path)
	h.svc.healTunSettings(ctx, orchestrator.SlotFakeIP, sr)
	wantHealed("healTunSettings", before)

	before = []byte(strings.ReplaceAll(string(readFile(t, path)), `"default_http_client"`, `"old_http_client"`))
	must(t, os.WriteFile(path, before, 0o644))
	h.svc.heal1140SlotMigration(ctx, orchestrator.SlotFakeIP)
	wantHealed("heal1140SlotMigration", before)
}

func TestRuleLabels_LogicalSystemAndLength(t *testing.T) {
	cfg := NewEmptyConfig()
	if err := cfg.AddRule(siteRule("a.example", strings.Repeat("я", maxRuleLabelRunes+1))); err == nil {
		t.Fatal("слишком длинное название принято")
	}
	must(t, cfg.AddRule(Rule{Action: "sniff", Label: "Системное"}))
	hybrid := siteRule("a.example", "Составное")
	hybrid.RuleSet = []string{"geo"}
	must(t, cfg.AddRule(hybrid))
	if got := cfg.Route.Rules; got[0].Label != "" || got[1].Type != "logical" || got[1].Label != "Составное" {
		t.Fatalf("название системного или составного правила: %+v", got)
	}
	if got := collapseNestedRules(Rule{Type: "logical", Mode: "or", Label: "Составное", Rules: []Rule{siteRule("a.example", "")}}); got.Label != "Составное" {
		t.Fatalf("название потеряно при сворачивании: %+v", got)
	}
}
