package main

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type migrateLog struct{ info, warn []string }

func (l *migrateLog) Info(_, _, m string)  { l.info = append(l.info, m) }
func (l *migrateLog) Warn(_, _, m string)  { l.warn = append(l.warn, m) }
func (l *migrateLog) Error(_, _, m string) { l.warn = append(l.warn, m) }

// legacyAWG — 15-awg.json до 2.22 с выходом и dns-<tag> на каждый тег.
func legacyAWG(tags ...string) string {
	var obs, srvs []string
	for i, tag := range tags {
		iface := "nwg" + string(rune('0'+i))
		obs = append(obs, `{"type":"direct","tag":"`+tag+`","bind_interface":"`+iface+`","domain_resolver":{"server":"dns-`+tag+`"}}`)
		srvs = append(srvs, `{"type":"udp","tag":"dns-`+tag+`","server":"1.1.1.1","detour":"`+tag+`"}`)
	}
	return `{"outbounds":[` + strings.Join(obs, ",") + `],"dns":{"servers":[` + strings.Join(srvs, ",") + `]}}`
}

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

func newMigrateOrch(t *testing.T, configDir string) *singboxorch.Orchestrator {
	t.Helper()
	o := singboxorch.NewWithAppliedPath(configDir, nil, filepath.Join(t.TempDir(), "applied.json"))
	t.Cleanup(o.Close)
	for _, m := range singboxorch.KnownSlots() {
		if err := o.Register(m); err != nil {
			t.Fatal(err)
		}
	}
	return o
}

// Ссылки вне config.d — выбранный выход прокси для устройств, глобальный
// выход маршрутизатора, класс QoS, маршрут загрузчика, правило снимка
// автолиста — и ссылки в слотах под любым ключом удерживают outbound.
// Селектор 12-deviceproxy перечисляет все теги — это не ссылка.
func TestMigrateAWGOutbounds_References(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	tags := []string{"awg-proxy", "awg-global", "awg-qos", "awg-dl", "awg-backup",
		"awg-any", "awg-default", "awg-resolver", "awg-defres", "awg-unused"}
	writeRel(t, configDir, "15-awg.json", legacyAWG(tags...))
	writeRel(t, configDir, "12-deviceproxy.json", `{"outbounds":[{"type":"selector","tag":"dp","outbounds":["`+strings.Join(tags, `","`)+`"],"default":"awg-unused"}]}`)
	writeRel(t, configDir, "20-router.json", `{"experimental":{"whatever":{"x":["awg-any"]}}}`)
	writeRel(t, configDir, "disabled/21-fakeip.json", `{"outbounds":[{"type":"selector","tag":"g","outbounds":["direct"],"default":"awg-default"}]}`)
	writeRel(t, configDir, "pending/90-user.json", `{"outbounds":[{"type":"vless","tag":"v","domain_resolver":"awg-resolver"}]}`)
	writeRel(t, configDir, "21-fakeip.json", `{"route":{"default_domain_resolver":{"server":"dns-awg-defres"}}}`)
	writeRel(t, dataDir, "autolist-removed-backup.json", `{"version":1,"capturedAt":"2026-12-01T00:00:00Z","rule":{"outbound":"awg-backup"}}`)
	if err := deviceproxy.NewStore(filepath.Join(dataDir, "deviceproxy.json")).SaveInstance(deviceproxy.Instance{ID: "p2", Name: "P2", Port: 1081, SelectedOutbound: "awg-proxy"}); err != nil {
		t.Fatal(err)
	}
	settings := storage.NewSettingsStore(dataDir)
	if err := settings.Update(func(s *storage.Settings) error {
		s.SingboxRouter.GlobalOutbound = "awg-global"
		s.SingboxRouter.QoSClasses = []storage.SingboxQoSClass{{DSCP: 46, Outbound: "awg-qos"}}
		s.Download.RouteTag = "awg-dl"
		return nil
	}); err != nil {
		t.Fatal(err)
	}

	log := &migrateLog{}
	changed, err := migrateAWGOutbounds(dataDir, newMigrateOrch(t, configDir), settings, nil, log)
	if err != nil || !changed {
		t.Fatalf("changed=%v err=%v", changed, err)
	}
	raw, _ := os.ReadFile(filepath.Join(configDir, "15-awg.json"))
	got := string(raw)
	for _, keep := range tags[:len(tags)-1] {
		if !strings.Contains(got, `"`+keep+`"`) {
			t.Errorf("%s удалён:\n%s", keep, got)
		}
	}
	if strings.Contains(got, "awg-unused") {
		t.Errorf("awg-unused остался:\n%s", got)
	}
	if len(log.info) != 2 || !strings.Contains(log.info[0], "awg-unused") || !strings.Contains(log.info[1], "awg-proxy") {
		t.Errorf("журнал: %+v", log)
	}
}

// I5: нечитаемый deviceproxy.json — отказ без записи и без маркера, а не
// «выбранных выходов нет»; сам файл не трогается (не карантин).
func TestMigrateAWGOutbounds_BrokenDeviceProxyFailsClosed(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "15-awg.json", legacyAWG("awg-proxy"))
	writeRel(t, dataDir, "deviceproxy.json", `{"instances":[{"id":"p","selectedOutbound":"awg-pro`)
	_, err := migrateAWGOutbounds(dataDir, newMigrateOrch(t, configDir), storage.NewSettingsStore(dataDir), nil, &migrateLog{})
	if err == nil {
		t.Fatal("ждали ошибку")
	}
	raw, _ := os.ReadFile(filepath.Join(configDir, "15-awg.json"))
	if !strings.Contains(string(raw), "awg-proxy") {
		t.Fatalf("файл переписан:\n%s", raw)
	}
	if _, err := os.Stat(filepath.Join(dataDir, awgOutboundsMigratedMarker)); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен")
	}
	if _, err := os.Stat(filepath.Join(dataDir, "deviceproxy.json")); err != nil {
		t.Fatalf("deviceproxy.json убран: %v", err)
	}
}

// F999: перенос уже прошёл (маркер стоит) — битый deviceproxy.json больше не
// роняет шаг загрузки: иначе схема 42 не ставилась бы никогда.
func TestMigrateAWGOutbounds_DoneIgnoresBrokenDeviceProxy(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, dataDir, awgOutboundsMigratedMarker, "")
	writeRel(t, dataDir, "deviceproxy.json", `{"instances":[`)
	changed, err := migrateAWGOutbounds(dataDir, newMigrateOrch(t, configDir), storage.NewSettingsStore(dataDir), nil, &migrateLog{})
	if err != nil || changed {
		t.Fatalf("changed=%v err=%v, ждали false, nil", changed, err)
	}
}

// O3: защита CRUD выхода ищет ссылки только в значениях ключей-ссылок: тег
// `nl` при domain_suffix ["nl"] и теги, совпавшие со значением type (vless,
// udp), не заперты; ссылка правила — заперта. Миграция — по строке (ложная
// ссылка там только сохраняет выход).
func TestAWGCRUDReferences_ReferenceKeysOnly(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "20-router.json", `{"outbounds":[{"type":"vless","tag":"g","server":"srv"}],"dns":{"servers":[{"type":"udp","tag":"d","server":"1.1.1.1"}]},"route":{"rules":[{"domain_suffix":["nl"],"outbound":"de"}]}}`)
	orch := newMigrateOrch(t, configDir)
	settings := storage.NewSettingsStore(dataDir)
	got, err := awgCRUDReferences(orch, settings, nil, newCascadeRefs(t, orch))([]string{"nl", "de", "vless", "udp"})
	if err != nil {
		t.Fatal(err)
	}
	if got["nl"] || got["vless"] || got["udp"] || !got["de"] {
		t.Fatalf("CRUD: %v", got)
	}
	got, err = awgMigrationReferences(orch, settings, nil)([]string{"nl", "de"})
	if err != nil {
		t.Fatal(err)
	}
	if !got["nl"] || !got["de"] {
		t.Fatalf("миграция: %v", got)
	}
}

// Защита CRUD выхода: ссылка на dns-<tag> из слота и правило снимка автолиста
// (M1) — ссылки; битый снимок — отказ, а не «ссылки нет».
func TestAWGOutboundReferences_DNSTagAndAutolistBackup(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "20-router.json", `{"dns":{"rules":[{"domain_suffix":["corp"],"server":"dns-nl"}]}}`)
	writeRel(t, dataDir, "autolist-removed-backup.json", `{"version":1,"capturedAt":"2026-12-01T00:00:00Z","rule":{"outbound":"de"}}`)
	orch := newMigrateOrch(t, configDir)
	refs := awgCRUDReferences(orch, storage.NewSettingsStore(dataDir), nil, newCascadeRefs(t, orch))
	got, err := refs([]string{"nl", "dns-nl", "de", "dns-de"})
	if err != nil {
		t.Fatal(err)
	}
	if got["nl"] || !got["dns-nl"] || !got["de"] || got["dns-de"] {
		t.Fatalf("got %v", got)
	}
	writeRel(t, dataDir, "autolist-removed-backup.json", `{"version":1,`)
	if _, err := refs([]string{"de"}); err == nil {
		t.Fatal("битый снимок — ждали ошибку")
	}
}

// Нечитаемый слот (каталог на месте файла — падает и под root) — отказ.
func TestMigrateAWGOutbounds_UnreadableSlotFailsClosed(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "15-awg.json", legacyAWG("awg-a"))
	if err := os.MkdirAll(filepath.Join(configDir, "pending", "20-router.json"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := migrateAWGOutbounds(dataDir, newMigrateOrch(t, configDir), storage.NewSettingsStore(dataDir), nil, &migrateLog{}); err == nil {
		t.Fatal("ждали ошибку")
	}
	if _, err := os.Stat(filepath.Join(dataDir, awgOutboundsMigratedMarker)); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен")
	}
}

// R1: копии 20/21 прежних версий — direct с тегом из 15 снимается (ссылка
// правила остаётся и удерживает выход в 15), direct на интерфейс каталога AWG с
// другим тегом остаётся с предупреждением.
func TestMigrateAWGOutbounds_LegacyDirectsInRouterSlots(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "15-awg.json", legacyAWG("awg-a", "awg-b"))
	writeRel(t, configDir, "20-router.json", `{"outbounds":[{"type":"direct","tag":"awg-a","bind_interface":"nwg0"}],"route":{"rules":[{"outbound":"awg-a"}]}}`)
	writeRel(t, configDir, "disabled/21-fakeip.json", `{"outbounds":[{"type":"direct","tag":"awg-b","bind_interface":"nwg1"},{"type":"direct","tag":"mine","bind_interface":"nwg9"}]}`)
	catalog := func(context.Context) ([]awgoutbounds.Interface, error) {
		return []awgoutbounds.Interface{{Name: "nwg0"}, {Name: "nwg1"}, {Name: "nwg9"}}, nil
	}
	log := &migrateLog{}
	changed, err := migrateAWGOutbounds(dataDir, newMigrateOrch(t, configDir), storage.NewSettingsStore(dataDir), catalog, log)
	if err != nil || !changed {
		t.Fatalf("changed=%v err=%v", changed, err)
	}
	r20, _ := os.ReadFile(filepath.Join(configDir, "20-router.json"))
	r21, _ := os.ReadFile(filepath.Join(configDir, "disabled/21-fakeip.json"))
	if strings.Contains(string(r20), `"bind_interface"`) || !strings.Contains(string(r20), `"outbound": "awg-a"`) {
		t.Errorf("20-router.json:\n%s", r20)
	}
	if strings.Contains(string(r21), `"awg-b"`) || !strings.Contains(string(r21), `"mine"`) {
		t.Errorf("disabled/21-fakeip.json:\n%s", r21)
	}
	r15, _ := os.ReadFile(filepath.Join(configDir, "15-awg.json"))
	if !strings.Contains(string(r15), `"awg-a"`) || strings.Contains(string(r15), `"awg-b"`) {
		t.Errorf("15-awg.json:\n%s", r15)
	}
	joined := strings.Join(log.info, "\n")
	if !strings.Contains(joined, "20-router.json: awg-a") || !strings.Contains(joined, "disabled/21-fakeip.json: awg-b") {
		t.Errorf("журнал info: %v", log.info)
	}
	if len(log.warn) != 1 || !strings.Contains(log.warn[0], "mine (nwg9)") {
		t.Errorf("журнал warn: %v", log.warn)
	}
}

// R1: битая копия 20/21 — отказ миграции без записи 15 и без маркера.
func TestMigrateAWGOutbounds_BrokenRouterCopyFailsClosed(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "15-awg.json", legacyAWG("awg-a"))
	writeRel(t, configDir, "pending/20-router.json", `{"outbounds":[`)
	if _, err := migrateAWGOutbounds(dataDir, newMigrateOrch(t, configDir), storage.NewSettingsStore(dataDir), nil, &migrateLog{}); err == nil {
		t.Fatal("ждали ошибку")
	}
	raw, _ := os.ReadFile(filepath.Join(configDir, "15-awg.json"))
	if !strings.Contains(string(raw), "awg-a") {
		t.Fatalf("15 переписан:\n%s", raw)
	}
	if _, err := os.Stat(filepath.Join(dataDir, awgOutboundsMigratedMarker)); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен")
	}
}

// R7: слот не зарегистрирован (Register упал) — его ссылок миграция не видит,
// поэтому отказ без записи и без маркера, а не удаление выходов.
func TestMigrateAWGOutbounds_UnregisteredSlotFailsClosed(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	writeRel(t, configDir, "15-awg.json", legacyAWG("awg-a"))
	writeRel(t, configDir, "20-router.json", `{"route":{"final":"awg-a"}}`)
	o := singboxorch.NewWithAppliedPath(configDir, nil, filepath.Join(t.TempDir(), "applied.json"))
	t.Cleanup(o.Close)
	for _, m := range singboxorch.KnownSlots() {
		if m.Slot == singboxorch.SlotRouter {
			continue
		}
		if err := o.Register(m); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := migrateAWGOutbounds(dataDir, o, storage.NewSettingsStore(dataDir), nil, &migrateLog{}); err == nil {
		t.Fatal("ждали ошибку")
	}
	raw, _ := os.ReadFile(filepath.Join(configDir, "15-awg.json"))
	if !strings.Contains(string(raw), "awg-a") {
		t.Fatalf("выход удалён:\n%s", raw)
	}
	if _, err := os.Stat(filepath.Join(dataDir, awgOutboundsMigratedMarker)); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен")
	}
}
