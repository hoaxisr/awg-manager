package main

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// newTestCore собирает ядро над временными каталогами: dir — каталог
// sing-box (config.d), dataDir — каталог данных. queries/commands nil: ядру без
// NDMS они не нужны, ровно как тестам internal/singbox (newOrchedOperator).
func newTestCore(t *testing.T) singboxCore {
	t.Helper()
	return newTestCoreIn(t, t.TempDir())
}

// newTestCoreIn — то же, но над ЗАДАННЫМ каталогом config.d: нужен тестам,
// которые заранее кладут туда легаси-раскладку под миграции.
func newTestCoreIn(t *testing.T, dir string) singboxCore {
	t.Helper()
	dataDir := t.TempDir()
	settingsStore := storage.NewSettingsStore(dataDir)
	loggingService := logging.NewService(settingsStore)
	t.Cleanup(loggingService.Stop)
	return buildSingboxCore(singboxCoreDeps{
		settings: settingsStore,
		appLog:   loggingService,
		bus:      events.NewBus(),
		bootLog:  logging.NewScopedLogger(loggingService, logging.GroupSystem, logging.SubCleanup),
		dataDir:  dataDir,
		dir:      dir,
	})
}

// F487: без явного dir ядро берёт каталог, розданный applyDataDir.
func TestBuildSingboxCore_UsesDataDirSingbox(t *testing.T) {
	restorePaths(t)
	sb := filepath.Join(t.TempDir(), "singbox")
	singboxDataDir = sb
	core := newTestCoreIn(t, "")
	if got := core.op.ConfigDir(); !strings.HasPrefix(got, sb) {
		t.Fatalf("config.d = %q, ждали внутри %q", got, sb)
	}
	// F305: и бинарь — установка из песочницы не переписывает боевой.
	if got := core.op.Binary(); !strings.HasPrefix(got, sb) {
		t.Fatalf("бинарь = %q, ждали внутри %q", got, sb)
	}
}

// Пин на проводку слотов внутри buildSingboxCore: Register + Bootstrap +
// SetOrch. Запись 10-tunnels.json идёт через оркестратор, поэтому любой
// пропущенный шаг проводки виден отказом ApplyConfig.
// Краснеет на мутации «убрать op.SetOrch(orch)» — ApplyConfig возвращает
// «apply tunnels config: orchestrator not wired».
//
// Честно про границу пина: он пинит ЗАПИСЬ слота, но не валидацию. Без
// бинаря sing-box (dev-машина, CI) валидация падает, оператор считает
// merged-конфиг сломанным не нами и пишет слот через ветку
// mergedAlreadyInvalid (operator_tunnels.go:649-654) — зелёный получается
// именно оттуда.
func TestBuildSingboxCore_ApplyConfigWritesSlot(t *testing.T) {
	core := newTestCore(t)

	cfg := singbox.NewConfig()
	cfg.AddTunnelWithListenPort("A", "vless", "h", 1, 0, json.RawMessage(`{"type":"vless","tag":"A"}`))
	if err := core.op.ApplyConfig(context.Background(), cfg); err != nil {
		t.Fatalf("ApplyConfig: %v", err)
	}

	slot := filepath.Join(core.op.ConfigDir(), "10-tunnels.json")
	if _, err := os.Stat(slot); err != nil {
		t.Fatalf("слот не записан: %v", err)
	}
}

// Пин на конструирующие строки setupSingboxRuntime: потерянное присваивание
// полю *app компилятор не ловит (класс дефекта 0c663c006), а nil-поле
// доезжает до первого обращения уже в рантайме.
// Краснеет на мутации «удалить любую строку постройки» — например
// a.subSvc = subscription.NewService(...).
// singboxInstaller НЕ проверяется: на dev-машине detectArch() уходит в
// warn-ветку и поле остаётся nil — это легальное прод-состояние.
//
// Проверки развёрнуты по полям намеренно: таблица со значениями в any
// была бы вакуумной — типизированный nil-указатель, положенный в
// интерфейс, не равен nil, и мутант проходил бы зелёным.
func TestSetupSingboxRuntime_FieldsConstructed(t *testing.T) {
	dataDir := t.TempDir()
	settingsStore := storage.NewSettingsStore(dataDir)
	loggingService := logging.NewService(settingsStore)
	t.Cleanup(loggingService.Stop)
	a := &app{
		dataDir:        dataDir,
		singboxDir:     t.TempDir(),
		settingsStore:  settingsStore,
		settings:       &storage.Settings{},
		loggingService: loggingService,
		bootLog:        logging.NewScopedLogger(loggingService, logging.GroupSystem, logging.SubCleanup),
		eventBus:       events.NewBus(),
	}

	a.setupSingboxRuntime()

	if a.singboxOp == nil {
		t.Error("singboxOp не собран")
	}
	if a.sbOrch == nil {
		t.Error("sbOrch не собран")
	}
	if a.subStore == nil {
		t.Error("subStore не собран")
	}
	if a.subAdapter == nil {
		t.Error("subAdapter не собран")
	}
	if a.subSvc == nil {
		t.Error("subSvc не собран")
	}
	if a.subGroupStore == nil {
		t.Error("subGroupStore не собран")
	}
}

// F34: миграция device-proxy переписывает файлы мимо оркестратора, значит
// переживший рестарт sing-box держит старый merged-конфиг до случайного
// reload. Флаг миграций обязан её учитывать — по нему демон решает перечитать
// конфиг живого процесса.
//
// Мутация для пина: убрать `|| deviceProxyMigrated` из сборки singboxCore —
// компилируется (переменная остаётся читаемой в `_ = deviceProxyMigrated`),
// тест краснеет.
func TestBuildSingboxCore_DeviceProxyMigrationSetsMigratedFlag(t *testing.T) {
	dir := t.TempDir()
	configD := filepath.Join(dir, "config.d")
	if err := os.MkdirAll(configD, 0755); err != nil {
		t.Fatalf("mkdir config.d: %v", err)
	}
	// Легаси-раскладка: device-proxy сидит ВНУТРИ слота туннелей.
	legacy := `{"inbounds":[{"type":"socks","tag":"device-proxy-in","listen":"127.0.0.1","listen_port":1080}],` +
		`"outbounds":[{"type":"direct","tag":"direct"}],"route":{"rules":[]}}`
	if err := os.WriteFile(filepath.Join(configD, "10-tunnels.json"), []byte(legacy), 0644); err != nil {
		t.Fatalf("seed 10-tunnels.json: %v", err)
	}

	core := newTestCoreIn(t, dir)

	if !core.migrated {
		t.Error("core.migrated = false: миграция device-proxy не попала в reload-триггер")
	}
	if _, err := os.Stat(filepath.Join(configD, "12-deviceproxy.json")); err != nil {
		t.Fatalf("миграция не отработала: %v", err)
	}
}

// AWG3 удалён в 2.22: правило на тег его endpoint'а, оставшееся в 20-router,
// убирает миграция при сборке ядра — иначе оно висело бы unknown-outbound, и
// проверка оркестратора отказывала бы в каждом reload.
func TestBuildSingboxCore_AWG3RuleRemoved(t *testing.T) {
	dir := t.TempDir()
	configD := filepath.Join(dir, "config.d")
	if err := os.MkdirAll(configD, 0755); err != nil {
		t.Fatal(err)
	}
	for name, body := range map[string]string{
		"16-awg3.json":   `{"endpoints":[{"type":"awg","tag":"awg3-nl"}]}`,
		"20-router.json": `{"route":{"rules":[{"domain":["a.com"],"outbound":"awg3-nl"}]}}`,
	} {
		if err := os.WriteFile(filepath.Join(configD, name), []byte(body), 0644); err != nil {
			t.Fatal(err)
		}
	}
	core := newTestCoreIn(t, dir)
	if !core.migrated {
		t.Error("migrated=false после удаления AWG3")
	}
	if res := core.orch.Validate(); strings.Contains(res.Error(), "awg3-nl") {
		t.Errorf("висячая ссылка на AWG3: %s", res.Error())
	}
}
