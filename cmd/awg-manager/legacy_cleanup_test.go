package main

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

func writeFile(t *testing.T, path string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
}

func exists(path string) bool {
	_, err := os.Lstat(path)
	return err == nil
}

func TestCleanRemovedIntegrations(t *testing.T) {
	root := t.TempDir()
	d := removedIntegrationDeps{
		dataDir:  filepath.Join(root, "data"),
		binDir:   filepath.Join(root, "bin"),
		runDir:   filepath.Join(root, "run-awgm"),
		hookPath: filepath.Join(root, "netfilter.d", "hook.sh"),
	}
	lockDir := filepath.Join(root, "locks")
	d.tunnels = storage.NewAWGTunnelStoreWithLockDir(filepath.Join(d.dataDir, "tunnels"), lockDir)

	if err := d.tunnels.Create(&storage.AWGTunnel{ID: "wdttraw-de", Name: "raw", Backend: "wdtt-raw"}); err != nil {
		t.Fatal(err)
	}
	if err := d.tunnels.Create(&storage.AWGTunnel{ID: "awg1", Name: "keep", Backend: "kernel"}); err != nil {
		t.Fatal(err)
	}

	gone := []string{
		filepath.Join(d.binDir, "wdtt-client"), filepath.Join(d.binDir, "freeturn-server"),
		filepath.Join(d.dataDir, "proxy-instances.json"), filepath.Join(d.dataDir, "wdtt.json"),
		filepath.Join(d.dataDir, "freeturn-version.json"),
		filepath.Join(d.dataDir, "obf-clusterm-version.json"),
		filepath.Join(d.dataDir, "run", "wdtt-de.pid"),
		filepath.Join(d.dataDir, "wdtt", "server", "x", "passwords.json"),
		filepath.Join(d.dataDir, "freeturn", "links-x.json"),
		filepath.Join(d.runDir, "x.sock"), d.hookPath,
	}
	kept := []string{
		filepath.Join(d.binDir, "awgm-wg-obfuscator-phobos"),
		filepath.Join(d.dataDir, "obf-phobos-version.json"),
		filepath.Join(d.dataDir, "settings.json"),
		filepath.Join(d.dataDir, "run", "app.pid"),
	}
	for _, f := range append(append([]string{}, gone...), kept...) {
		writeFile(t, f)
	}
	if err := os.WriteFile(filepath.Join(d.dataDir, "proxy-instances.json"), []byte(`{"instances":[]}`), 0o644); err != nil {
		t.Fatal(err)
	}

	// Живой процесс с именем интеграции: копия sleep под нужным argv0.
	sleepBin, err := exec.LookPath("sleep")
	if err != nil {
		t.Skip("нет sleep")
	}
	data, err := os.ReadFile(sleepBin)
	if err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(d.binDir, "wdtt-server")
	if err := os.WriteFile(fake, data, 0o755); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(fake, "60")
	if err := cmd.Start(); err != nil {
		t.Skipf("не удалось запустить копию sleep: %v", err)
	}
	exited := make(chan error, 1)
	go func() { exited <- cmd.Wait() }()
	t.Cleanup(func() { _ = cmd.Process.Kill() })

	deleted := []string{}
	d.listIfaces = func(context.Context) ([]ndms.Interface, error) {
		return []ndms.Interface{
			{ID: "OpkgTun17", Description: "AWGM WDTT Raw Client: de"},
			{ID: "OpkgTun3", Description: "AWGM WG Server"},
			{ID: "Wireguard0", Description: "AWGM WDTT"},
		}, nil
	}
	d.deleteIface = func(_ context.Context, name string) error {
		deleted = append(deleted, name)
		return nil
	}
	var warns []string
	d.warn = func(step, msg string) { warns = append(warns, step+": "+msg) }

	cleanRemovedIntegrationsIn(context.Background(), d)

	if len(warns) != 0 {
		t.Fatalf("предупреждения: %v", warns)
	}
	select {
	case <-exited:
	case <-time.After(15 * time.Second):
		t.Fatal("процесс интеграции не остановлен")
	}
	for _, f := range gone {
		if exists(f) {
			t.Errorf("остался %s", f)
		}
	}
	if exists(d.runDir) {
		t.Error("остался runtime-каталог")
	}
	for _, f := range kept {
		if !exists(f) {
			t.Errorf("удалён чужой файл %s", f)
		}
	}
	if _, err := d.tunnels.Get("wdttraw-de"); err == nil {
		t.Error("запись wdtt-raw не удалена")
	}
	if _, err := d.tunnels.Get("awg1"); err != nil {
		t.Errorf("обычный туннель пропал: %v", err)
	}
	if len(deleted) != 1 || deleted[0] != "OpkgTun17" {
		t.Errorf("снесено в NDMS: %v, ждали только OpkgTun17", deleted)
	}

	// Повторный прогон на уже чистой системе — без ошибок и без побочек.
	deleted = nil
	d.listIfaces = func(context.Context) ([]ndms.Interface, error) { return nil, nil }
	cleanRemovedIntegrationsIn(context.Background(), d)
	if len(warns) != 0 || len(deleted) != 0 {
		t.Fatalf("повторный прогон: warns=%v deleted=%v", warns, deleted)
	}
}

// Отказ NDMS не должен ронять чистку: остальное сделано, ошибка в журнал.
func TestCleanRemovedIntegrations_NDMSFailureOnlyLogs(t *testing.T) {
	root := t.TempDir()
	var warns []string
	cleanRemovedIntegrationsIn(context.Background(), removedIntegrationDeps{
		dataDir: root, binDir: root, runDir: filepath.Join(root, "run"),
		hookPath:   filepath.Join(root, "hook.sh"),
		listIfaces: func(context.Context) ([]ndms.Interface, error) { return nil, errors.New("rci down") },
		warn:       func(step, msg string) { warns = append(warns, step) },
	})
	if len(warns) != 1 || warns[0] != "ndms list" {
		t.Fatalf("warns = %v", warns)
	}
}

// fakeIPT — таблицы iptables в памяти: ключ "table/chain", правила в форме -S.
type fakeIPT struct {
	rules map[string][]string
	calls []string
}

func (f *fakeIPT) table(args []string) (string, []string) {
	if len(args) >= 2 && args[0] == "-t" {
		return args[1], args[2:]
	}
	return "filter", args
}

func (f *fakeIPT) list(_ context.Context, args ...string) (string, error) {
	tbl, rest := f.table(args)
	if len(rest) != 2 || rest[0] != "-S" {
		return "", errors.New("fake: не листинг")
	}
	rs, ok := f.rules[tbl+"/"+rest[1]]
	if !ok {
		return "", errors.New("No chain/target/match by that name")
	}
	return strings.Join(rs, "\n"), nil
}

func (f *fakeIPT) run(_ context.Context, args ...string) error {
	f.calls = append(f.calls, strings.Join(args, " "))
	tbl, rest := f.table(args)
	switch rest[0] {
	case "-D", "-C":
		key := tbl + "/" + rest[1]
		want := "-A " + strings.Join(rest[1:], " ")
		for i, r := range f.rules[key] {
			// живое правило может быть с кавычками у комментария
			if strings.ReplaceAll(r, `"`, "") == want {
				if rest[0] == "-D" {
					f.rules[key] = slices.Delete(slices.Clone(f.rules[key]), i, i+1)
				}
				return nil
			}
		}
		return errors.New("Bad rule (does a matching rule exist in that chain?)")
	case "-F":
		f.rules[tbl+"/"+rest[1]] = nil
	case "-X":
		delete(f.rules, tbl+"/"+rest[1])
	}
	return nil
}

func TestSweepWdttIptables(t *testing.T) {
	f := &fakeIPT{rules: map[string][]string{
		"filter/FORWARD": {
			"-A FORWARD -i wdttraw0 -m comment --comment AWGM_WDTT -j ACCEPT",
			`-A FORWARD -s 10.66.0.0/16 -d 192.168.1.0/24 -m comment --comment "AWGM_WDTT_LAN" -j ACCEPT`,
			"-A FORWARD -i opkgtun17 -j ACCEPT",
			"-A FORWARD -i opkgtun1 -j ACCEPT",
			"-A FORWARD -i br0 -m comment --comment AWGM_WDTT_OTHER -j ACCEPT",
			"-A FORWARD -i br0 -m comment --comment AWGM_WG -j ACCEPT",
		},
		"filter/INPUT": {
			"-A INPUT -i opkgtun17 -p udp -m udp --dport 53 -j ACCEPT",
			"-A INPUT -i opkgtun17 -p udp -m udp --dport 5300 -j ACCEPT",
			"-A INPUT -i br0 -p udp -m udp --dport 53 -j ACCEPT",
		},
		"nat/PREROUTING": {
			"-A PREROUTING -i opkgtun17 -p tcp -m tcp --dport 53 -j DNAT --to-destination 10.70.0.1:53",
			"-A PREROUTING -i br0 -p tcp -m tcp --dport 53 -j DNAT --to-destination 192.168.1.1:53",
		},
		"nat/POSTROUTING": {
			"-A POSTROUTING -s 10.70.0.0/16 ! -o opkgtun17 -m comment --comment AWGM_WDTT -j MASQUERADE",
			"-A POSTROUTING -s 10.70.0.0/16 ! -o opkgtun17 -m comment --comment AWGM_WDTT -j MASQUERADE",
			"-A POSTROUTING -s 10.1.0.0/16 -m comment --comment AWGM_WDTT_LAN -j MASQUERADE",
		},
		"mangle/PREROUTING": {
			"-A PREROUTING -i wdttraw0 -j CONNMARK --set-xmark 0x1/0xffffffff",
			"-A PREROUTING -m comment --comment AWGM-WDTT-POLICY -j MARK --set-xmark 0x2/0xffffffff",
			"-A PREROUTING -i br0 -j MARK --set-xmark 0x3/0xffffffff",
		},
		"mangle/FORWARD": {
			"-A FORWARD -j awgm_wdtt_mangle",
			"-A FORWARD -j awgm_wdtt_mangle",
			"-A FORWARD -j other",
		},
		"mangle/awgm_wdtt_mangle": {"-A awgm_wdtt_mangle -s 10.70.0.0/16 -p tcp -j TCPMSS --clamp-mss-to-pmtu"},
	}}
	var warns []string
	d := removedIntegrationDeps{iptRun: f.run, iptList: f.list,
		warn: func(step, msg string) { warns = append(warns, step+": "+msg) }}
	ifaces := []ndms.Interface{{ID: "OpkgTun17", Description: "AWGM WDTT"}}

	sweepWdttIptables(context.Background(), d, ifaces)

	want := map[string][]string{
		"filter/FORWARD": {
			"-A FORWARD -i opkgtun1 -j ACCEPT",
			"-A FORWARD -i br0 -m comment --comment AWGM_WDTT_OTHER -j ACCEPT",
			"-A FORWARD -i br0 -m comment --comment AWGM_WG -j ACCEPT",
		},
		"filter/INPUT": {
			"-A INPUT -i opkgtun17 -p udp -m udp --dport 5300 -j ACCEPT",
			"-A INPUT -i br0 -p udp -m udp --dport 53 -j ACCEPT",
		},
		"nat/PREROUTING":    {"-A PREROUTING -i br0 -p tcp -m tcp --dport 53 -j DNAT --to-destination 192.168.1.1:53"},
		"nat/POSTROUTING":   {"-A POSTROUTING -s 10.1.0.0/16 -m comment --comment AWGM_WDTT_LAN -j MASQUERADE"},
		"mangle/PREROUTING": {"-A PREROUTING -i br0 -j MARK --set-xmark 0x3/0xffffffff"},
		"mangle/FORWARD":    {"-A FORWARD -j other"},
	}
	// Сверка меток точная: AWGM_WDTT_LAN в nat/POSTROUTING не равна AWGM_WDTT и остаётся.
	for k, w := range want {
		if !slices.Equal(f.rules[k], w) {
			t.Errorf("%s = %q, want %q", k, f.rules[k], w)
		}
	}
	if _, ok := f.rules["mangle/awgm_wdtt_mangle"]; ok {
		t.Error("цепочка awgm_wdtt_mangle осталась")
	}
	if len(warns) != 0 {
		t.Errorf("предупреждения: %v", warns)
	}

	// Повторный прогон — без удалений и без предупреждений.
	f.calls = nil
	sweepWdttIptables(context.Background(), d, ifaces)
	for _, c := range f.calls {
		if strings.Contains(c, " -D ") && !strings.Contains(c, " -C ") {
			t.Errorf("повторный прогон удаляет: %s", c)
		}
	}
	if len(warns) != 0 {
		t.Errorf("повторный прогон: %v", warns)
	}
}

func TestDropWdttIngressRefs(t *testing.T) {
	dir := t.TempDir()
	raw := `{"schemaVersion":32,"singboxRouter":{"ingressInterfaces":["iface:wdtt0","iface:nwg6","iface:wdttraw0","iface:nwg5"]}}`
	if err := os.WriteFile(filepath.Join(dir, "settings.json"), []byte(raw), 0o644); err != nil {
		t.Fatal(err)
	}
	st := storage.NewSettingsStore(dir)
	if err := dropWdttIngressRefs(st); err != nil {
		t.Fatal(err)
	}
	got, err := storage.NewSettingsStore(dir).Load()
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{"iface:nwg6", "iface:nwg5"}; !slices.Equal(got.SingboxRouter.IngressInterfaces, want) {
		t.Fatalf("ingress = %v, want %v", got.SingboxRouter.IngressInterfaces, want)
	}
	if err := dropWdttIngressRefs(st); err != nil { // идемпотентность
		t.Fatal(err)
	}
}

func TestCleanRemovedIntegrations_FreeturnClientsFiles(t *testing.T) {
	root := t.TempDir()
	data, awgm, outside := filepath.Join(root, "data"), filepath.Join(root, "awgm"), filepath.Join(root, "other")
	inAwgm, inData, out := filepath.Join(awgm, "ft-clients.json"), filepath.Join(data, "x", "clients.json"), filepath.Join(outside, "secret.json")
	fixed := filepath.Join(awgm, "fixed-clients.json") // не упомянут в записях
	for _, f := range []string{inAwgm, inData, out, fixed} {
		writeFile(t, f)
	}
	rec := `{"instances":[
	 {"id":"a","freeturnServer":{"clientsFile":"` + inAwgm + `"}},
	 {"id":"b","freeturnServer":{"clientsFile":"` + inData + `"}},
	 {"id":"c","freeturnServer":{"clientsFile":"` + out + `"}},
	 {"id":"d","freeturnServer":{"clientsFile":"` + awgm + `/../other/secret.json"}},
	 {"id":"e","freeturnClient":{}}]}`
	if err := os.WriteFile(filepath.Join(data, "proxy-instances.json"), []byte(rec), 0o644); err != nil {
		t.Fatal(err)
	}
	var warns []string
	d := removedIntegrationDeps{dataDir: data, awgmDir: awgm, binDir: root, runDir: filepath.Join(root, "run"),
		hookPath: filepath.Join(root, "h.sh"), warn: func(step, msg string) { warns = append(warns, step) }}

	cleanRemovedIntegrationsIn(context.Background(), d)

	for _, f := range []string{inAwgm, inData} {
		if exists(f) {
			t.Errorf("остался %s", f)
		}
	}
	for _, f := range []string{out, fixed} {
		if !exists(f) {
			t.Errorf("удалён %s", f)
		}
	}
	if len(warns) != 2 { // два пути вне каталогов
		t.Errorf("warns = %v", warns)
	}

	// Файла записей нет — фиксированный ft-clients.json не трогаем.
	writeFile(t, inAwgm)
	warns = nil
	cleanRemovedIntegrationsIn(context.Background(), d)
	if !exists(inAwgm) || len(warns) != 0 {
		t.Errorf("без proxy-instances.json: exists=%v warns=%v", exists(inAwgm), warns)
	}
}

func TestCleanRemovedIntegrationsLate(t *testing.T) {
	dir := t.TempDir()
	write := func(name, body string) {
		if err := os.WriteFile(filepath.Join(dir, name+".json"), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("awgm1", `{"id":"awgm1","wdttClientId":"de"}`)
	write("awgm2", `{"id":"awgm2","freeTurnClientId":"x"}`)
	write("awgm3", `{"id":"awgm3","wdttClientId":"","peer":{"endpoint":"127.0.0.1:9000"}}`)
	write("awgm4", `{"id":"awgm4"}`)

	var deleted []string
	var warns []string
	d := removedIntegrationLateDeps{
		tunnelDir:    dir,
		deleteTunnel: func(_ context.Context, id string) error { deleted = append(deleted, id); return nil },
		warn:         func(step, msg string) { warns = append(warns, step+": "+msg) },
	}
	cleanRemovedIntegrationsLateIn(context.Background(), d)
	slices.Sort(deleted)
	if want := []string{"awgm1", "awgm2"}; !slices.Equal(deleted, want) {
		t.Errorf("удалено %v, want %v", deleted, want)
	}
	if len(warns) != 0 {
		t.Errorf("warns = %v", warns)
	}

	// Сбой удаления — только журнал.
	warns = nil
	d.deleteTunnel = func(context.Context, string) error { return errors.New("busy") }
	cleanRemovedIntegrationsLateIn(context.Background(), d)
	if len(warns) != 2 {
		t.Errorf("warns = %v", warns)
	}
}

// Туннель с пометкой снятого clusterM доводится на роутере: свой host-route
// релея снимается по подписи (адреса в записи больше нет), а выключенный в
// панели, но живой в NDMS туннель останавливается штатно. Уже остановленный
// не трогается — повтор на каждом старте не шлёт команд.
func TestCleanRemovedIntegrationsLate_SettlesRemovedClusterM(t *testing.T) {
	dir := t.TempDir()
	write := func(name, body string) {
		if err := os.WriteFile(filepath.Join(dir, name+".json"), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("awg22", `{"id":"awg22","enabled":false,"obfuscatorRemoved":"clusterm"}`)
	write("awg23", `{"id":"awg23","enabled":false,"obfuscatorRemoved":"clusterm"}`)
	write("awg24", `{"id":"awg24","enabled":true,"obfuscatorRemoved":"clusterm"}`)
	write("awg25", `{"id":"awg25","enabled":false}`)

	states := map[string]tunnel.State{
		"awg22": tunnel.StateBroken, "awg23": tunnel.StateDisabled,
		"awg24": tunnel.StateRunning, "awg25": tunnel.StateBroken,
	}
	var routes, stopped, warns []string
	d := removedIntegrationLateDeps{
		tunnelDir:    dir,
		deleteTunnel: func(context.Context, string) error { t.Fatal("удаление не ждали"); return nil },
		removeObfRoutes: func(_ context.Context, comment string) error {
			routes = append(routes, comment)
			return nil
		},
		tunnelState: func(_ context.Context, id string) tunnel.State { return states[id] },
		stopTunnel:  func(_ context.Context, id string) error { stopped = append(stopped, id); return nil },
		warn:        func(step, msg string) { warns = append(warns, step+": "+msg) },
	}
	cleanRemovedIntegrationsLateIn(context.Background(), d)
	slices.Sort(routes)
	if want := []string{"awgm-obfuscator awg22", "awgm-obfuscator awg23", "awgm-obfuscator awg24"}; !slices.Equal(routes, want) {
		t.Errorf("маршруты сняты для %v, want %v", routes, want)
	}
	if want := []string{"awg22"}; !slices.Equal(stopped, want) {
		t.Errorf("остановлены %v, want %v", stopped, want)
	}
	if len(warns) != 0 {
		t.Errorf("warns = %v", warns)
	}

	// Сбои — только журнал; неизвестное состояние (RCI молчит) — без остановки.
	routes, stopped, warns = nil, nil, nil
	states["awg22"] = tunnel.StateUnknown
	d.removeObfRoutes = func(context.Context, string) error { return errors.New("rci") }
	cleanRemovedIntegrationsLateIn(context.Background(), d)
	if len(stopped) != 0 || len(warns) != 3 {
		t.Errorf("stopped=%v warns=%v", stopped, warns)
	}
}

// Zapret удалён из панели: метка последнего запуска в каталоге данных — наш
// файл, его убираем; отсутствие файла — не ошибка.
func TestCleanRemovedIntegrations_ZapretLastRunning(t *testing.T) {
	root := t.TempDir()
	data := filepath.Join(root, "data")
	marker := filepath.Join(data, "zapret-last-running")
	writeFile(t, marker)
	var warns []string
	d := removedIntegrationDeps{dataDir: data, awgmDir: filepath.Join(root, "awgm"), binDir: root, runDir: filepath.Join(root, "run"),
		hookPath: filepath.Join(root, "h.sh"), warn: func(step, msg string) { warns = append(warns, step+": "+msg) }}

	cleanRemovedIntegrationsIn(context.Background(), d)
	if exists(marker) {
		t.Errorf("остался %s", marker)
	}
	cleanRemovedIntegrationsIn(context.Background(), d)
	if len(warns) != 0 {
		t.Errorf("warns = %v", warns)
	}
}

// clusterM удалён в 2.22: туннель с ним теряет обфускатор, получает реальный
// адрес сервера вместо loopback релея, выключается (сервер ClusterM без
// обфускации не ответит) и несёт пометку; phobos не трогаем; бинарь удаляем.
func TestCleanRemovedIntegrations_ClusterMTunnels(t *testing.T) {
	root := t.TempDir()
	d := removedIntegrationDeps{
		dataDir:  filepath.Join(root, "data"),
		binDir:   filepath.Join(root, "bin"),
		runDir:   filepath.Join(root, "run-awgm"),
		hookPath: filepath.Join(root, "h.sh"),
		warn:     func(step, msg string) { t.Errorf("warn %s: %s", step, msg) },
	}
	d.tunnels = storage.NewAWGTunnelStoreWithLockDir(filepath.Join(d.dataDir, "tunnels"), filepath.Join(root, "locks"))
	cm := &storage.AWGTunnel{ID: "awg1", Name: "cm", Backend: "nativewg", Enabled: true,
		Peer:       storage.AWGPeer{Endpoint: "127.0.0.1:40001"},
		Obfuscator: &storage.Obfuscator{Flavor: "clusterm", Target: "vpn.example.com:51820", Key: "k", Masking: "STUN", LocalPort: 40001}}
	ph := &storage.AWGTunnel{ID: "awg2", Name: "ph", Backend: "nativewg", Enabled: true,
		Peer:       storage.AWGPeer{Endpoint: "127.0.0.1:40002"},
		Obfuscator: &storage.Obfuscator{Flavor: storage.ObfuscatorFlavorPhobos, Target: "1.2.3.4:443", Key: "k", Masking: "MEDIA", LocalPort: 40002}}
	for _, tn := range []*storage.AWGTunnel{cm, ph} {
		if err := d.tunnels.Create(tn); err != nil {
			t.Fatal(err)
		}
	}
	bin := filepath.Join(d.binDir, "awgm-wg-obfuscator-clusterm")
	writeFile(t, bin)

	cleanRemovedIntegrationsIn(context.Background(), d)

	got, err := d.tunnels.Get("awg1")
	if err != nil {
		t.Fatal(err)
	}
	if got.Obfuscator != nil || got.Peer.Endpoint != "vpn.example.com:51820" || got.Enabled || got.ObfuscatorRemoved != "clusterm" {
		t.Errorf("clusterM-туннель: obf=%v endpoint=%q enabled=%v mark=%q", got.Obfuscator, got.Peer.Endpoint, got.Enabled, got.ObfuscatorRemoved)
	}
	keep, _ := d.tunnels.Get("awg2")
	if keep.Obfuscator == nil || keep.Peer.Endpoint != "127.0.0.1:40002" || !keep.Enabled || keep.ObfuscatorRemoved != "" {
		t.Errorf("phobos-туннель изменён: %+v", keep)
	}
	if exists(bin) {
		t.Errorf("остался %s", bin)
	}

	// Повторный запуск — без изменений и без предупреждений.
	before, _ := os.Stat(filepath.Join(d.dataDir, "tunnels", "awg1.json"))
	cleanRemovedIntegrationsIn(context.Background(), d)
	after, _ := os.Stat(filepath.Join(d.dataDir, "tunnels", "awg1.json"))
	if before == nil || after == nil || !after.ModTime().Equal(before.ModTime()) {
		t.Errorf("повтор переписал запись туннеля")
	}
}
