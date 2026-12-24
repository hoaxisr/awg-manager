package main

import (
	"os"
	"strings"
	"testing"
)

// Слушатель существования диспетчера — единственный путь, которым UI узнаёт о
// внешнем создании/снятии интерфейса (tunnels, servers). Пропавший вызов
// сборка и тесты диспетчера не заметят.
func TestSetupEventWiring_WiresExistencePublisher(t *testing.T) {
	src, err := os.ReadFile("wiring_routing.go")
	if err != nil {
		t.Fatalf("чтение проводки: %v", err)
	}
	body := string(src)
	start := strings.Index(body, "func (a *app) setupEventWiring()")
	if start < 0 {
		t.Fatal("setupEventWiring не найдена — проверку надо переписать под новое имя")
	}
	end := strings.Index(body[start:], "\n}\n")
	if end < 0 {
		t.Fatal("не видно конца setupEventWiring")
	}
	if !strings.Contains(body[start:start+end], "SetExistenceListed(existencePublisher(") {
		t.Fatal("setupEventWiring не вешает existencePublisher: UI не узнает о внешнем создании/снятии интерфейса")
	}
}

// F1038: выходы static NAT серверов пересчитываются по хукам NDMS. Пропавший
// вызов сборка и тесты managed не заметят.
// Мутация: убрать вызов → красный.
func TestWiring_RoutingChangedReconcilesStaticNAT(t *testing.T) {
	src, err := os.ReadFile("wiring_core.go")
	if err != nil {
		t.Fatalf("чтение проводки: %v", err)
	}
	_, body, ok := strings.Cut(string(src), "SetRoutingChanged(func() {")
	if !ok {
		t.Fatal("слушатель SetRoutingChanged не найден — проверку надо переписать")
	}
	body, _, _ = strings.Cut(body, "\n\t})\n")
	if !strings.Contains(body, "a.managedService.ReconcileStaticNAT(") {
		t.Fatal("хуки NDMS не пересчитывают static NAT: новый туннель останется без подмены источника")
	}
}

// На старте — в обеих ветках, на загрузке роутера и на перезапуске демона, —
// ASC серверов сверяется с роутером, а следом пересчитываются выходы static
// NAT. Пропавший вызов сборка и тесты managed не заметят.
// Мутация: убрать любой из четырёх → красный.
func TestBoot_BothBranchesSyncManagedServers(t *testing.T) {
	src, err := os.ReadFile("boot.go")
	if err != nil {
		t.Fatalf("чтение старта: %v", err)
	}
	cold, warm, ok := strings.Cut(string(src), "// Not booting — mark done immediately.")
	if !ok {
		t.Fatal("ветка перезапуска демона не найдена — проверку надо переписать")
	}
	for name, body := range map[string]string{"загрузка роутера": cold, "перезапуск демона": warm} {
		// Ключ — первым: по нему сверка и пересчёт узнают свой интерфейс.
		_, after, ok := strings.Cut(body, "\ta.managedService.MigratePrivateKeys(")
		if !ok {
			t.Errorf("%s: ключи серверов не дочитываются", name)
		}
		if _, after, ok = strings.Cut(after, "\ta.managedService.MigrateServerASC("); !ok {
			t.Errorf("%s: ASC серверов не сверяется с роутером", name)
		}
		if !strings.Contains(after, "\ta.managedService.ReconcileStaticNAT(") {
			t.Errorf("%s: static NAT серверов не пересчитывается", name)
		}
	}
}

// ASC сервера, изменённый мимо панели, догоняет запись по чужому сохранению
// конфигурации: без проводки он терялся бы при сбросе NDMS до перезапуска.
func TestWiring_ForeignSaveSyncsServerASC(t *testing.T) {
	src, err := os.ReadFile("wiring_routing.go")
	if err != nil {
		t.Fatalf("чтение проводки: %v", err)
	}
	if !strings.Contains(string(src), "\ta.ndmsSaveCoord.SetForeignSaved(func() { a.managedService.SyncServerASC(") {
		t.Fatal("чужое сохранение конфигурации не сверяет ASC серверов")
	}
}

// П22: вердикт «свой хук» выносит точка входа spool по кредитам стора
// интерфейсов. Без claimer'а (nil-безопасен, п.10) каждый свой хук — чужой:
// список и публикация на каждое своё создание/снятие, проба и замок
// оркестратора на свой ifdestroyed, своя грань conf — в settle/окно. Сборка и
// тесты пакетов этого не заметят.
// Мутация: NewHookSink(a.ndmsDispatcher, nil) → красный.
func TestWiring_HookSinkClaimsFromInterfaces(t *testing.T) {
	src, err := os.ReadFile("wiring_core.go")
	if err != nil {
		t.Fatalf("чтение проводки: %v", err)
	}
	if !strings.Contains(string(src), "api.NewHookSink(a.ndmsDispatcher, a.ndmsQueries.Interfaces)") {
		t.Fatal("точка входа spool не гасит кредиты стора интерфейсов: свои хуки станут чужими")
	}
}

// П25: конец нашего сохранения — событие ConfigurationSaved шины ndm. Без
// клиента шины координатор остаётся «без шины»: полёт кончается ответом на
// POST, и `no interface` идёт во время записи (D-N3). Сборка и тесты пакетов
// этого не заметят. Клиент — сразу за координатором (busUp до первого POST).
// Мутация: убрать NewBusReader/Start или адаптер события → красный.
func TestWiring_NDMBusWired(t *testing.T) {
	src, err := os.ReadFile("wiring_tunnels.go")
	if err != nil {
		t.Fatalf("чтение проводки: %v", err)
	}
	body := string(src)
	coord := strings.Index(body, "a.ndmsSaveCoord = ndmscommand.NewSaveCoordinator(")
	bus := strings.Index(body, "ndmsevents.NewSaveBusReader(ndmsevents.DefaultBusPath, a.ndmsSaveCoord,")
	cmds := strings.Index(body, "a.ndmsCommands = ndmscommand.NewCommands(")
	if coord < 0 || bus < 0 || cmds < 0 || !(coord < bus && bus < cmds) {
		t.Fatalf("клиент шины не между координатором и командами: coord=%d bus=%d cmds=%d", coord, bus, cmds)
	}
	for _, want := range []string{
		"if err := ndmBus.Start(); err != nil {",
		"a.deferOnExit(ndmBus.Stop)",
	} {
		if !strings.Contains(body, want) {
			t.Fatalf("в проводке шины нет %q", want)
		}
	}
}

// M2: уборка (`opkg remove`) сносит записи — туннели, managed `no interface`
// после сохранения снятых DNS-маршрутов — и ждёт конец сохранения той же
// шиной, что демон: без неё полёт кончался ответом POST, и `no` шёл во время
// записи (D-N3). Fallback 0 у уборки запрещён.
// Мутация: снять клиент шины или вернуть SetSaveTimings(…, 0, …) → красный.
func TestWiring_CleanupNDMBusWired(t *testing.T) {
	src, err := os.ReadFile("cleanup.go")
	if err != nil {
		t.Fatalf("чтение уборки: %v", err)
	}
	body := string(src)
	coord := strings.Index(body, "cleanupNDMSSave := ndmscommand.NewSaveCoordinator(")
	bus := strings.Index(body, "ndmsevents.NewSaveBusReader(ndmsevents.DefaultBusPath, cleanupNDMSSave,")
	cmds := strings.Index(body, "cleanupNDMSCommands := ndmscommand.NewCommands(")
	if coord < 0 || bus < 0 || cmds < 0 || !(coord < bus && bus < cmds) {
		t.Fatalf("клиент шины уборки не между координатором и командами: coord=%d bus=%d cmds=%d", coord, bus, cmds)
	}
	for _, want := range []string{"if err := cleanupBus.Start(); err != nil {", "defer cleanupBus.Stop()"} {
		if !strings.Contains(body, want) {
			t.Fatalf("в уборке нет %q", want)
		}
	}
	if strings.Contains(body, "SetSaveTimings(") {
		t.Fatal("уборка переопределяет потолки сохранения (fallback 0 — `no` во время записи)")
	}
}

// R1: последнее сохранение `opkg remove` — со своим бюджетом, не с ptCtx
// снятий policy-tun: с шиной оно ждёт конец записи, и съеденный снятиями ctx
// отказал бы до POST (снятые записи — сироты после ребута роутера).
// Мутация: saveCtx от ptCtx → красный.
func TestWiring_CleanupFinalSaveOwnBudget(t *testing.T) {
	src, err := os.ReadFile("cleanup.go")
	if err != nil {
		t.Fatalf("чтение уборки: %v", err)
	}
	body := string(src)
	if strings.Contains(body, ".Save(ptCtx)") || !strings.Contains(body, "(configSaver{sc: cleanupNDMSSave}).Save(saveCtx)") ||
		!strings.Contains(body, "saveCtx, saveCancel := context.WithTimeout(context.Background(),") {
		t.Fatal("последнее сохранение уборки делит ctx со снятиями policy-tun")
	}
}

// F623: перехват sb-router снимается при удалении пакета, и ДО CleanupAll — тот
// первым шагом гасит sing-box, и до конца уборки трафик устройств политики
// уходил бы в порты без слушателя. Пропавший или съехавший вниз вызов тесты
// пакетов не заметят.
// Мутации: убрать вызов → красный; перенести после CleanupAll → красный.
func TestRunCleanup_ReleasesNetfilterBeforeCleanupAll(t *testing.T) {
	src, err := os.ReadFile("cleanup.go")
	if err != nil {
		t.Fatalf("чтение cleanup.go: %v", err)
	}
	body := string(src)
	release := strings.Index(body, "router.ReleaseNetfilterForRemoval(")
	if release < 0 {
		t.Fatal("runCleanup не снимает перехват sb-router: правила переживут удаление пакета")
	}
	cleanupAll := strings.Index(body, ".CleanupAll(")
	if cleanupAll < 0 {
		t.Fatal("вызов CleanupAll не найден — проверку надо переписать")
	}
	if release > cleanupAll {
		t.Error("ReleaseNetfilterForRemoval стоит ПОСЛЕ CleanupAll: окно, когда перехват ведёт в остановленный sing-box")
	}
}

// Порты на WAN (REALITY и MTProto) открыты правилами ядра: снос хуков в prerm их
// не убирает, и после удаления пакета порт оставался бы открытым.
// Мутация: убрать любой из вызовов → красный.
func TestRunCleanup_ClosesWANPorts(t *testing.T) {
	src, err := os.ReadFile("cleanup.go")
	if err != nil {
		t.Fatalf("чтение cleanup.go: %v", err)
	}
	for _, call := range []string{"realityserver.SyncWANFirewall(0, false)", "tgwebproxy.SyncDirectWANFirewall(0, false)"} {
		if !strings.Contains(string(src), call) {
			t.Fatalf("runCleanup не снимает порт на WAN: нет %s", call)
		}
	}
}
