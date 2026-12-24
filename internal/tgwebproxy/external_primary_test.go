package tgwebproxy

import (
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/proxyutil"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

const externalPrimarySecret = "0123456789abcdef0123456789abcdef"

// newExternalPrimaryService — сервис с настоящими движком веб-прокси, Mux и
// проверкой конфигурации; mtg поддельный: он занимает фиксированные порты.
func newExternalPrimaryService(t *testing.T) (*Service, *TproxyEngine) {
	t.Helper()
	svc, _, fakes := setupTestService(t)
	engine := NewTproxyEngine(svc.tproxyDir())
	svc.workers = &WorkerSupervisor{mtg: fakeMtg{fakes}, tproxy: engine}
	svc.tproxyValidator = defaultTproxyValidator
	svc.mux = NewMux()
	svc.config.Enabled = true // UpdateConfig не включает прокси
	t.Cleanup(func() {
		_ = svc.mux.Stop()
		engine.Stop()
	})
	return svc, engine
}

// serveExternal поднимает на port чужой бэкенд.
func serveExternal(t *testing.T, port int) *http.Server {
	t.Helper()
	ln, err := proxyutil.Listen(fmt.Sprintf("127.0.0.1:%d", port))
	if err != nil {
		t.Fatalf("порт внешнего бэкенда занят: %v", err)
	}
	srv := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Owner", "external")
	})}
	go func() { _ = srv.Serve(ln) }()
	t.Cleanup(func() { _ = srv.Close() })
	return srv
}

func externalPrimaryConfig(t *testing.T, external bool) Config {
	return Config{
		Enabled:        true,
		Scenario:       ScenarioCDNHTTP,
		ListenPort:     testutil.FreePort(t),
		Secret:         externalPrimarySecret,
		PublicHostname: "first.example.com",
		Endpoints: []WebProxyEndpoint{
			{ID: "first", Hostname: "first.example.com", ListenPort: testutil.FreePort(t), AdminPort: testutil.FreePort(t), Preset: PresetCDNStatic, Enabled: true, ExternalBackend: external},
			{ID: "second", Hostname: "second.example.com", ListenPort: testutil.FreePort(t), AdminPort: testutil.FreePort(t), Preset: PresetStaticIP, Enabled: true},
		},
	}
}

// checkServedBy — кто отвечает за host через Mux: чужой бэкенд или наш движок.
func checkServedBy(t *testing.T, step string, svc *Service, host string, external bool) {
	t.Helper()
	cfg := svc.GetInternalConfig()
	req, err := http.NewRequest(http.MethodGet, fmt.Sprintf("http://127.0.0.1:%d/?bridge=%s", cfg.ListenPort, DeriveBridgeToken(host, cfg.ActiveSecrets()[0])), nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Host = host
	// Со сроком: порт, который никто не обслуживает, может принять соединение и молчать.
	resp, err := (&http.Client{Timeout: 30 * time.Second}).Do(req)
	if err != nil {
		t.Fatalf("%s: %s: %v", step, host, err)
	}
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusOK || (resp.Header.Get("X-Owner") == "external") != external {
		t.Errorf("%s: %s: код %d, отвечает %q, внешний бэкенд ожидался: %v", step, host, resp.StatusCode, resp.Header.Get("X-Owner"), external)
	}
}

func primaryFiles(svc *Service) (n int) {
	for _, name := range []string{"config.json", "profiles.json"} {
		if fileExists(filepath.Join(svc.tproxyDir(), name)) {
			n++
		}
	}
	return n
}

// Единственный домен с внешним бэкендом: движок ничего не слушает, но прокси
// считается работающим, и Mux ведёт на указанный порт — и после запуска панели.
func TestExternalPrimary_OnlyDomain(t *testing.T) {
	svc, engine := newExternalPrimaryService(t)
	cfg := externalPrimaryConfig(t, true)
	cfg.Endpoints = cfg.Endpoints[:1]
	serveExternal(t, cfg.Endpoints[0].ListenPort)

	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	check := func(step string) {
		t.Helper()
		checkServedBy(t, step, svc, "first.example.com", true)
		if len(engine.instances) != 0 || primaryFiles(svc) != 0 {
			t.Errorf("%s: встроенных серверов %d, файлов первого домена %d", step, len(engine.instances), primaryFiles(svc))
		}
		if st := svc.workers.GetWorkerState(workerTproxy); !st.Running {
			t.Errorf("%s: веб-прокси показан остановленным", step)
		}
	}
	check("сохранение")

	if err := svc.ShutdownRuntime(t.Context()); err != nil {
		t.Fatal(err)
	}
	if svc.workers.GetWorkerState(workerTproxy).Running {
		t.Error("после остановки веб-прокси показан работающим")
	}
	// Файлы остались от выпуска, который запускал для этого домена свой сервер.
	leaveFiles := func() {
		t.Helper()
		for _, name := range []string{"config.json", "profiles.json"} {
			if err := os.WriteFile(filepath.Join(svc.tproxyDir(), name), []byte("{}"), 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
	leaveFiles()
	if err := svc.StartConfigured(); err != nil {
		t.Fatalf("StartConfigured: %v", err)
	}
	check("запуск")
	leaveFiles()
	if err := svc.ReconcileRuntime(); err != nil {
		t.Fatalf("ReconcileRuntime: %v", err)
	}
	check("сверка")
}

// Второй, наш домен работает при внешнем первом и переживает правку
// пользователей, которая применяется только к работающим движкам.
func TestExternalPrimary_SecondDomainOurs(t *testing.T) {
	svc, _ := newExternalPrimaryService(t)
	cfg := externalPrimaryConfig(t, true)
	serveExternal(t, cfg.Endpoints[0].ListenPort)
	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	checkServedBy(t, "сохранение", svc, "first.example.com", true)
	checkServedBy(t, "сохранение", svc, "second.example.com", false)

	if err := svc.RotateSecret(); err != nil {
		t.Fatalf("RotateSecret: %v", err)
	}
	checkServedBy(t, "смена секрета", svc, "first.example.com", true)
	checkServedBy(t, "смена секрета", svc, "second.example.com", false)
}

// Поле переключают на работающем сервере — сохранением формы и кандидатом
// мастера. Порт первого домена переходит из рук в руки.
func TestExternalPrimary_Toggle(t *testing.T) {
	apply := map[string]func(svc *Service, cfg Config) error{
		"UpdateConfig": (*Service).UpdateConfig,
		"кандидат": func(svc *Service, cfg Config) error {
			txID, err := svc.PrepareCandidate("", cfg)
			if err != nil {
				return err
			}
			if err := svc.CommitPrepared(txID); err != nil {
				return err
			}
			return svc.FinalizePrepared(txID)
		},
	}
	for name, apply := range apply {
		t.Run(name, func(t *testing.T) {
			svc, _ := newExternalPrimaryService(t)
			own := externalPrimaryConfig(t, false)
			external := own
			external.Endpoints = append([]WebProxyEndpoint(nil), own.Endpoints...)
			external.Endpoints[0].ExternalBackend = true

			if err := apply(svc, own); err != nil {
				t.Fatalf("наш: %v", err)
			}
			checkServedBy(t, "наш", svc, "first.example.com", false)
			if primaryFiles(svc) != 2 {
				t.Errorf("файлов первого домена %d", primaryFiles(svc))
			}

			if err := apply(svc, external); err != nil {
				t.Fatalf("внешний: %v", err)
			}
			// Порт уже свободен: чужой бэкенд занимает его сразу.
			backend := serveExternal(t, own.Endpoints[0].ListenPort)
			checkServedBy(t, "внешний", svc, "first.example.com", true)
			checkServedBy(t, "внешний", svc, "second.example.com", false)
			if primaryFiles(svc) != 0 {
				t.Errorf("остались файлы первого домена: %d", primaryFiles(svc))
			}

			// Порт держит чужой бэкенд — отказ, всё остаётся как было.
			if err := apply(svc, own); err == nil {
				t.Fatal("занятый порт принят")
			}
			if !svc.GetInternalConfig().Endpoints[0].ExternalBackend {
				t.Error("после отказа сохранено переключение")
			}
			checkServedBy(t, "отказ", svc, "first.example.com", true)
			checkServedBy(t, "отказ", svc, "second.example.com", false)

			_ = backend.Close()
			if err := apply(svc, own); err != nil {
				t.Fatalf("снова наш: %v", err)
			}
			checkServedBy(t, "снова наш", svc, "first.example.com", false)
			checkServedBy(t, "снова наш", svc, "second.example.com", false)
		})
	}
}

// Порт внешнего бэкенда — чужой: ни кандидат, ни загрузка его не меняют, даже
// когда он в диапазоне 8080–8999, откуда свои порты переезжают.
func TestExternalBackendPortKept(t *testing.T) {
	svc, _, _ := setupTestService(t)
	cfg := externalPrimaryConfig(t, true)
	cfg.Endpoints[0].ListenPort, cfg.Endpoints[0].AdminPort = 8090, 0
	cfg.Endpoints = append(cfg.Endpoints,
		WebProxyEndpoint{ID: "third", Hostname: "third.example.com", ListenPort: 8091, Preset: PresetStaticIP, Enabled: true, ExternalBackend: true},
		WebProxyEndpoint{ID: "fourth", Hostname: "fourth.example.com", ListenPort: 8092, AdminPort: 8093, Preset: PresetStaticIP, Enabled: true},
	)
	check := func(step string) {
		t.Helper()
		eps := svc.GetInternalConfig().Endpoints
		if len(eps) != 4 || eps[0].ListenPort != 8090 || eps[2].ListenPort != 8091 {
			t.Fatalf("%s: порт внешнего бэкенда изменён: %+v", step, eps)
		}
		if eps[0].AdminPort != 0 || eps[2].AdminPort != 0 {
			t.Errorf("%s: внешнему бэкенду назначен admin-порт: %+v", step, eps)
		}
		if eps[3].ListenPort != 18090 || eps[3].AdminPort != 18092 {
			t.Errorf("%s: свой домен остался на %d/%d", step, eps[3].ListenPort, eps[3].AdminPort)
		}
	}

	txID, err := svc.PrepareCandidate("", cfg)
	if err != nil {
		t.Fatalf("PrepareCandidate: %v", err)
	}
	if err := svc.CommitPrepared(txID); err != nil {
		t.Fatalf("CommitPrepared: %v", err)
	}
	check("кандидат")
	if fileExists(filepath.Join(svc.tproxyDir(), "config_third.json")) {
		t.Error("внешнему бэкенду записан config_third.json")
	}

	if err := svc.loadAndMigrateConfig(); err != nil {
		t.Fatal(err)
	}
	check("загрузка")

	// Прежний формат: свои порты переезжают при загрузке, чужие — нет.
	raw, err := os.ReadFile(svc.cfgPath())
	if err != nil {
		t.Fatal(err)
	}
	raw = []byte(strings.NewReplacer("18090", "8092", "18092", "8093").Replace(string(raw)))
	if err := os.WriteFile(svc.cfgPath(), raw, 0600); err != nil {
		t.Fatal(err)
	}
	if err := svc.loadAndMigrateConfig(); err != nil {
		t.Fatal(err)
	}
	check("загрузка со старыми портами")
}

// Отказ не первого домена: остальные работают, статус не говорит, что работает
// всё, в журнале — имя домена. Порт освободился — следующее применение
// поднимает и его.
// Мутации: degraded не ставится, не сбрасывается при применении и остановке; из
// GetStatus убран domainFailed; нет записи в журнал; отказ прерывает цикл;
// прежний сервер домена оставлен работать → красный.
func TestDomainFailure_OthersServeAndStatusTells(t *testing.T) {
	svc, engine := newExternalPrimaryService(t)
	spy := &appLogSpy{}
	svc.SetAppLogger(spy)
	cfg := externalPrimaryConfig(t, false)
	cfg.Endpoints = append(cfg.Endpoints, WebProxyEndpoint{
		ID: "third", Hostname: "third.example.com", ListenPort: testutil.FreePort(t), AdminPort: testutil.FreePort(t), Preset: PresetStaticIP, Enabled: true,
	})
	blocker := serveExternal(t, cfg.Endpoints[1].ListenPort)
	check := func(step string, running bool) {
		t.Helper()
		checkServedBy(t, step, svc, "first.example.com", false)
		checkServedBy(t, step, svc, "third.example.com", false)
		if st := svc.GetStatus(); st.Running != running || !st.WebProxyOnline {
			t.Errorf("%s: running=%v, webproxy_online=%v; ждали %v, true", step, st.Running, st.WebProxyOnline, running)
		}
		if got := strings.Contains(strings.Join(spy.lines, "\n"), "second.example.com"); got == running {
			t.Errorf("%s: журнал: %q", step, spy.lines)
		}
		spy.lines = nil
	}

	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	check("порт занят", false)

	_ = blocker.Close()
	if err := svc.ReconcileRuntime(); err != nil {
		t.Fatalf("ReconcileRuntime: %v", err)
	}
	check("порт свободен", true)
	checkServedBy(t, "порт свободен", svc, "second.example.com", false)

	// Конфигурация домена нечитаема: сервер с прежними секретами не остаётся.
	epCfg := filepath.Join(svc.tproxyDir(), "config_second.json")
	if err := os.Remove(epCfg); err != nil {
		t.Fatal(err)
	}
	if err := engine.Apply(svc.GetInternalConfig()); err != nil {
		t.Fatalf("Apply: %v", err)
	}
	check("нет конфигурации", false)
	if engine.instances["second"] != nil {
		t.Error("нет конфигурации: прежний сервер домена работает")
	}

	engine.Stop()
	if engine.HasFailedDomains() {
		t.Error("после остановки остался отказ домена")
	}
}

// Домены обменялись портами: новый владелец порта не застаёт на нём прежнего.
// Мутация: снимать серверы по одному, перед подъёмом каждого → красный.
func TestDomainsSwapPorts(t *testing.T) {
	svc, _ := newExternalPrimaryService(t)
	cfg := externalPrimaryConfig(t, false)
	cfg.Endpoints = append(cfg.Endpoints, WebProxyEndpoint{
		ID: "third", Hostname: "third.example.com", ListenPort: testutil.FreePort(t), AdminPort: testutil.FreePort(t), Preset: PresetStaticIP, Enabled: true,
	})
	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	swapped := cfg
	swapped.Endpoints = append([]WebProxyEndpoint(nil), cfg.Endpoints...)
	swapped.Endpoints[1].ListenPort, swapped.Endpoints[2].ListenPort = cfg.Endpoints[2].ListenPort, cfg.Endpoints[1].ListenPort
	// Движок напрямую: сохранение ещё и перезапускает его целиком, что скрыло бы отказ.
	svc.mu.Lock()
	_, err := svc.syncProfilesLocked(swapped)
	svc.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	if err := svc.workers.tproxy.Apply(swapped); err != nil {
		t.Fatalf("Apply: %v", err)
	}
	if svc.workers.tproxy.HasFailedDomains() {
		t.Error("домен не поднялся на освобождённом порту")
	}
}

// Страница, открытая до обновления, присылает удалённый режим: он заменяется, а
// домены работают.
// Мутации: без замены в updateConfig; без замены в PrepareCandidate → красный.
func TestSaveFromOldPage_FileHTTPSMode(t *testing.T) {
	for name, apply := range map[string]func(svc *Service, cfg Config) error{
		"форма": (*Service).UpdateConfig,
		"мастер": func(svc *Service, cfg Config) error {
			txID, err := svc.PrepareCandidate("", cfg)
			if err != nil {
				return err
			}
			if err := svc.CommitPrepared(txID); err != nil {
				return err
			}
			return svc.FinalizePrepared(txID)
		},
	} {
		t.Run(name, func(t *testing.T) {
			svc, _ := newExternalPrimaryService(t)
			cfg := externalPrimaryConfig(t, true)
			serveExternal(t, cfg.Endpoints[0].ListenPort)
			cfg.NetworkPreset, cfg.CarrierMode = "cdn_file_https", "file-https-v1"
			for i := range cfg.Endpoints {
				cfg.Endpoints[i].Preset, cfg.Endpoints[i].CarrierMode = "cdn_file_https", "file-https-v1"
			}
			if err := apply(svc, cfg); err != nil {
				t.Fatalf("сохранение: %v", err)
			}
			got := svc.GetInternalConfig()
			for _, ep := range append(got.Endpoints, WebProxyEndpoint{ID: "верхние поля", Preset: got.NetworkPreset, CarrierMode: got.CarrierMode}) {
				if ep.Preset != PresetCDNStatic || ep.CarrierMode != "https-lanes" {
					t.Errorf("%s: %s/%s", ep.ID, ep.Preset, ep.CarrierMode)
				}
			}
			checkServedBy(t, name, svc, "first.example.com", true)
			checkServedBy(t, name, svc, "second.example.com", false)
		})
	}
}

// Список доменов без записей — так его отдают мастер и карточка диспетчера: каждый
// домен получает свой сервер со своими портами и отвечает через Mux.
func TestWithHostEndpoints(t *testing.T) {
	for name, tc := range map[string]struct {
		hosts     string
		endpoints []WebProxyEndpoint
		want      string // домены записей по порядку
	}{
		"записей нет":              {hosts: "one.example.com, Two.example.com,two.example.com", want: "one.example.com two.example.com"},
		"новый рядом с прежним":    {hosts: "two.example.com,one.example.com", endpoints: []WebProxyEndpoint{{ID: "ep-1", Hostname: "one.example.com", Enabled: true}}, want: "one.example.com two.example.com"},
		"прежний первый не назван": {hosts: "two.example.com,three.example.com", endpoints: []WebProxyEndpoint{{ID: "ep-1", Hostname: "one.example.com", Enabled: true}, {ID: "ep-2", Hostname: "three.example.com", Enabled: true}}, want: "two.example.com three.example.com"},
		"порты и ID заняты":        {hosts: "one.example.com,two.example.com", endpoints: []WebProxyEndpoint{{ID: "ep-3", Hostname: "one.example.com", ListenPort: 18084, AdminPort: 18086, Enabled: true}}, want: "one.example.com two.example.com"},
	} {
		t.Run(name, func(t *testing.T) {
			svc, _ := newExternalPrimaryService(t)
			cfg := Config{Enabled: true, Scenario: ScenarioCDNHTTP, ListenPort: testutil.FreePort(t), Secret: externalPrimarySecret, NetworkPreset: PresetCDNStatic, PublicHostname: tc.hosts, Endpoints: tc.endpoints}.WithHostEndpoints()
			var hosts []string
			for i, ep := range cfg.Endpoints {
				hosts = append(hosts, ep.Hostname)
				if !ep.Enabled {
					t.Errorf("запись выключена: %+v", ep)
				}
				for _, o := range cfg.Endpoints[:i] {
					if o.ID == ep.ID || (o.ListenPort > 0 && o.ListenPort == ep.ListenPort) {
						t.Errorf("записи совпали: %+v и %+v", o, ep)
					}
				}
			}
			if got := strings.Join(hosts, " "); got != tc.want {
				t.Fatalf("записи %q, ждали %q", got, tc.want)
			}
			for i := range cfg.Endpoints { // порты по умолчанию на машине теста могут быть заняты
				cfg.Endpoints[i].ListenPort, cfg.Endpoints[i].AdminPort = testutil.FreePort(t), testutil.FreePort(t)
			}
			tx, err := svc.PrepareCandidate("", cfg)
			if err != nil {
				t.Fatal(err)
			}
			if err := svc.CommitPrepared(tx); err != nil {
				t.Fatal(err)
			}
			for _, host := range hosts {
				checkServedBy(t, name, svc, host, false)
			}
		})
	}

	// Один домен без записей остаётся как был: запись для него выводит GetEndpoints.
	if got := (Config{PublicHostname: "one.example.com"}).WithHostEndpoints(); got.Endpoints != nil {
		t.Errorf("лишняя запись: %+v", got.Endpoints)
	}
}

// Неверное имя нового или включённого домена — отказ до записи. Сохранённое прежде
// не мешает ни другим правкам, ни запуску.
// Правка: убрать проверку имён из updateConfig; убрать исключение для сохранённых.
func TestUpdateConfig_BadHostname(t *testing.T) {
	svc, _ := newExternalPrimaryService(t)
	cfg := externalPrimaryConfig(t, false)
	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatal(err)
	}
	with := func(i int, host string, enabled bool) Config {
		next := cfg
		next.Endpoints = slices.Clone(cfg.Endpoints)
		next.Endpoints[i].Hostname, next.Endpoints[i].Enabled = host, enabled
		return next
	}
	for i := range cfg.Endpoints {
		for _, host := range []string{"bad host", "single", "a.example.com,b.example.com"} {
			err := svc.UpdateConfig(with(i, host, true))
			if !errors.As(err, new(ConfigError)) || !strings.Contains(err.Error(), host) {
				t.Errorf("домен %d, %q: %v", i+1, host, err)
			}
		}
	}
	if err := svc.UpdateConfig(with(1, "", true)); !errors.As(err, new(ConfigError)) {
		t.Errorf("включённый домен без имени: %v", err)
	}
	if got := svc.GetInternalConfig().Endpoints; got[0].Hostname != "first.example.com" || got[1].Hostname != "second.example.com" {
		t.Fatalf("после отказа записано: %+v", got)
	}

	if err := svc.UpdateConfig(with(1, "bad host", false)); err != nil {
		t.Errorf("выключенный домен: %v", err)
	}
	if err := svc.UpdateConfig(with(1, "bad host", true)); !errors.As(err, new(ConfigError)) {
		t.Errorf("включение неверного имени: %v", err)
	}
	old := with(1, "bad host", true)
	svc.mu.Lock() // проверка бэкендов идёт в фоне
	svc.config.Endpoints = slices.Clone(old.Endpoints)
	svc.mu.Unlock()
	old.Endpoints[1].Description = "прежний"
	if err := svc.UpdateConfig(old); err != nil || svc.GetInternalConfig().Endpoints[1].Description != "прежний" {
		t.Errorf("правка рядом с сохранённым именем: %v", err)
	}
	if _, err := svc.PrepareCandidate("start", svc.GetInternalConfig()); err != nil {
		t.Errorf("запуск с сохранённым именем: %v", err)
	}
}
