package orchestrator

import (
	"os"
	"path/filepath"
	"testing"
)

func writeRel(t *testing.T, dir, rel, body string) {
	t.Helper()
	p := filepath.Join(dir, rel)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func registerAll(t *testing.T, o *Orchestrator) {
	t.Helper()
	for _, m := range KnownSlots() {
		if err := o.Register(m); err != nil {
			t.Fatal(err)
		}
	}
}

// Несколько исключённых слотов: 15-awg (сам владелец тегов) и 12-deviceproxy
// (его селектор перечисляет все AWG-теги) ссылкой не считаются.
func TestReferencedAmong_SeveralExcepts(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "15-awg.json", `{"outbounds":[{"tag":"nl"},{"tag":"de"}]}`)
	writeRel(t, dir, "12-deviceproxy.json", `{"outbounds":[{"type":"selector","tag":"dp","outbounds":["nl","de"]}]}`)
	writeRel(t, dir, "disabled/20-router.json", `{"anything":{"deep":["de"]}}`)
	got, err := o.ReferencedAmong([]string{"nl", "de"}, SlotAwg, SlotDeviceProxy)
	if err != nil {
		t.Fatal(err)
	}
	if got["nl"] || !got["de"] {
		t.Fatalf("got %v", got)
	}
}

// Объявленные теги outbound'ов (с endpoints) и DNS-серверов во всех копиях
// слотов, кроме исключённого.
func TestDeclaredTags_AllCopiesExceptSlot(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "15-awg.json", `{"outbounds":[{"tag":"own"}],"dns":{"servers":[{"tag":"dns-own"}]}}`)
	writeRel(t, dir, "20-router.json", `{"outbounds":[{"tag":"g"}],"dns":{"servers":[{"tag":"dns-r"}]}}`)
	writeRel(t, dir, "disabled/21-fakeip.json", `{"outbounds":[{"tag":"fk"}]}`)
	writeRel(t, dir, "pending/90-user.json", `{"endpoints":[{"tag":"ep"}],"dns":{"servers":[{"tag":"dns-u"}]}}`)
	writeRel(t, dir, "pending/13-subscriptions.json", `{broken`)
	got, err := o.DeclaredTags(SlotAwg)
	if err != nil {
		t.Fatal(err)
	}
	for _, tag := range []string{"g", "fk", "ep"} {
		if !got.Outbounds[tag] {
			t.Errorf("outbound %q не найден: %v", tag, got.Outbounds)
		}
	}
	for _, tag := range []string{"dns-r", "dns-u"} {
		if !got.DNSServers[tag] {
			t.Errorf("dns %q не найден: %v", tag, got.DNSServers)
		}
	}
	if got.Outbounds["own"] || got.DNSServers["dns-own"] {
		t.Errorf("исключённый слот попал: %+v", got)
	}
}

func TestDeclaredTags_UnreadableFails(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	// Каталог на месте файла — чтение падает и под root.
	if err := os.MkdirAll(filepath.Join(dir, "20-router.json"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := o.DeclaredTags(SlotAwg); err == nil {
		t.Fatal("ждали ошибку чтения")
	}
}

// R3: ключ объекта — не ссылка, ищутся только значения.
func TestReferencedAmong_KeysAreNotReferences(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "20-router.json", `{"experimental":{"nl":{"x":1}},"route":{"rules":[{"outbound":"de"}]}}`)
	got, err := o.ReferencedAmong([]string{"nl", "de"})
	if err != nil {
		t.Fatal(err)
	}
	if got["nl"] || !got["de"] {
		t.Fatalf("got %v", got)
	}
}

// O3: ссылка — только значение ключа-ссылки sing-box. Совпавшее значение
// условия правила (domain_suffix), поля type или адреса server ссылкой не
// считается.
func TestReferencedByKeyAmong_ValuesOfReferenceKeysOnly(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "20-router.json", `{
		"outbounds":[{"type":"direct","tag":"r-direct"},{"type":"vless","tag":"v","server":"srv"}],
		"dns":{"servers":[{"type":"udp","tag":"r-dns","server":"srvdns"}]},
		"route":{"rules":[{"domain_suffix":["nl"],"outbound":"r-direct"}]}}`)
	tags := []string{"nl", "udp", "direct", "vless", "r-direct", "r-dns", "srv", "srvdns"}
	got, err := o.ReferencedByKeyAmong(tags)
	if err != nil {
		t.Fatal(err)
	}
	for _, tag := range []string{"nl", "udp", "direct", "vless", "r-dns", "srv", "srvdns"} {
		if got[tag] {
			t.Errorf("%q — не ссылка: %v", tag, got)
		}
	}
	if !got["r-direct"] {
		t.Errorf("r-direct — ссылка правила: %v", got)
	}
}

// O3: реальная ссылка под каждым ключом-ссылкой блокирует; копии disabled/ и
// pending/ тоже считаются, исключённый слот — нет.
func TestReferencedByKeyAmong_EveryReferenceKey(t *testing.T) {
	cases := map[string]string{
		"route.rules[].outbound":        `{"route":{"rules":[{"outbound":"X"}]}}`,
		"route.rules logical":           `{"route":{"rules":[{"type":"logical","rules":[{"outbound":"X"}]}]}}`,
		"route.rules[].server resolve":  `{"route":{"rules":[{"action":"resolve","server":"X"}]}}`,
		"route.final":                   `{"route":{"final":"X"}}`,
		"route.default_domain_resolver": `{"route":{"default_domain_resolver":"X"}}`,
		"default_domain_resolver obj":   `{"route":{"default_domain_resolver":{"server":"X"}}}`,
		"rule_set download_detour":      `{"route":{"rule_set":[{"tag":"rs","download_detour":"X"}]}}`,
		"selector outbounds":            `{"outbounds":[{"type":"selector","tag":"g","outbounds":["X"]}]}`,
		"selector default":              `{"outbounds":[{"type":"selector","tag":"g","outbounds":["a"],"default":"X"}]}`,
		"outbound detour":               `{"outbounds":[{"type":"vless","tag":"v","detour":"X"}]}`,
		"endpoint detour":               `{"endpoints":[{"type":"wireguard","tag":"e","detour":"X"}]}`,
		"outbound domain_resolver":      `{"outbounds":[{"type":"vless","tag":"v","domain_resolver":"X"}]}`,
		"domain_resolver obj":           `{"outbounds":[{"type":"vless","tag":"v","domain_resolver":{"server":"X"}}]}`,
		"stun_domain_resolver":          `{"outbounds":[{"type":"hysteria2","tag":"h","stun_domain_resolver":"X"}]}`,
		"dns.servers[].detour":          `{"dns":{"servers":[{"type":"udp","tag":"d","server":"1.1.1.1","detour":"X"}]}}`,
		"dns.servers domain_resolver":   `{"dns":{"servers":[{"type":"https","tag":"d","server":"a.b","domain_resolver":"X"}]}}`,
		"dns.rules[].server":            `{"dns":{"rules":[{"domain":["a"],"server":"X"}]}}`,
		"dns.final":                     `{"dns":{"final":"X"}}`,
		"inbound detour":                `{"inbounds":[{"type":"mixed","tag":"in","detour":"X"}]}`,
		"external_ui_download_detour":   `{"experimental":{"clash_api":{"external_ui_download_detour":"X"}}}`,
	}
	for name, body := range cases {
		for _, rel := range []string{"20-router.json", "disabled/21-fakeip.json", "pending/90-user.json"} {
			o, dir := newTestOrch(t)
			registerAll(t, o)
			writeRel(t, dir, rel, body)
			got, err := o.ReferencedByKeyAmong([]string{"X"})
			if err != nil {
				t.Fatal(err)
			}
			if !got["X"] {
				t.Errorf("%s в %s: ссылка не найдена", name, rel)
			}
			if got, _ := o.ReferencedByKeyAmong([]string{"X"}, slotOf(t, rel)); got["X"] {
				t.Errorf("%s в %s: исключённый слот дал ссылку", name, rel)
			}
		}
	}
}

func slotOf(t *testing.T, rel string) Slot {
	t.Helper()
	for _, m := range KnownSlots() {
		if filepath.Base(rel) == m.Filename {
			return m.Slot
		}
	}
	t.Fatalf("нет слота для %s", rel)
	return ""
}

// O3: невалидный JSON (черновик) — запасной поиск тега в кавычках, а не пропуск.
func TestReferencedByKeyAmong_BrokenJSONFallsBackToQuoted(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "pending/20-router.json", `{"route":{"final":"X"`)
	got, err := o.ReferencedByKeyAmong([]string{"X", "Y"})
	if err != nil {
		t.Fatal(err)
	}
	if !got["X"] || got["Y"] {
		t.Fatalf("got %v", got)
	}
}

// R4: теги битого черновика не пропускаются — запасной поиск "tag":"…".
func TestDeclaredTags_BrokenJSONFallsBackToTagScan(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "pending/20-router.json", `{"outbounds":[{"type":"direct", "tag" : "nl"}],"dns":{"servers":[{"tag":"dns-x"`)
	got, err := o.DeclaredTags(SlotAwg)
	if err != nil {
		t.Fatal(err)
	}
	if !got.Outbounds["nl"] || !got.DNSServers["dns-x"] {
		t.Fatalf("got %+v", got)
	}
}
