package main

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/childproc"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/iptables"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
)

// bootStepWarn — предупреждение чистки: шаг загрузки 2.22 не прошёл.
func (a *app) bootStepWarn(step, msg string) {
	a.bootStepFailed.Store(true)
	a.bootLog.Warn("legacy-cleanup", step, msg)
}

// markSchemaCurrent поднимает схему настроек до 42, если все шаги загрузки
// 2.22 прошли: чистка удалённых интеграций, AWG3, AWG-outbound'ы, cache.db,
// KeenDNS. Переезд на пакет firc не входит — он фоновый и по кнопке.
func (a *app) markSchemaCurrent() {
	if a.bootStepFailed.Load() {
		if a.settingsStore.SchemaCurrent() {
			return // схема уже 42; провал шага записан самим шагом
		}
		a.bootLog.Warn("schema", "", "шаги загрузки 2.22 прошли не все, схема настроек не поднята; повтор на следующем старте")
		return
	}
	if err := a.settingsStore.MarkSchemaCurrent(); err != nil {
		a.bootLog.Warn("schema", "", err.Error())
	}
}

// cleanRemovedIntegrations — боевая проводка чистки: пути прошивки и NDMS.
// Зовётся после setupNDMS (RCI уже отвечает) и до оркестратора.
func (a *app) cleanRemovedIntegrations(ctx context.Context) {
	d := removedIntegrationDeps{
		dataDir:     a.dataDir,
		awgmDir:     "/opt/etc/awgm",
		binDir:      "/opt/bin",
		runDir:      "/tmp/awgm",
		hookPath:    "/opt/etc/ndm/netfilter.d/61-awgm-wdtt-forward.sh",
		tunnels:     a.awgStore,
		settings:    a.settingsStore,
		listIfaces:  a.ndmsQueries.Interfaces.List,
		deleteIface: confirmingOpkgTun{a.ndmsCommands.Interfaces, a.ndmsQueries.Interfaces}.DeleteOpkgTun,
		warn:        a.bootStepWarn,
	}
	// Без iptables в Entware правил нашего производства нет, и листинг на
	// каждом старте только засорял бы журнал.
	if _, err := os.Stat(iptables.Binary); err == nil {
		d.iptRun = iptables.Run
		d.iptList = iptables.RunOutput
	}
	cleanRemovedIntegrationsIn(ctx, d)
}

// cleanRemovedIntegrationsLate — вторая половина чистки: то, что требует
// оркестратора. Зовётся до setupServer (раньше оркестратора ещё нет, позже —
// HTTP уже принимает запросы).
// Оркестратор подхватывает удаляемый туннель из стора сам (ensureTunnel),
// LoadState не нужен.
func (a *app) cleanRemovedIntegrationsLate() {
	cleanRemovedIntegrationsLateIn(context.Background(), removedIntegrationLateDeps{
		tunnelDir:    filepath.Join(a.dataDir, "tunnels"),
		deleteTunnel: a.tunnelService.Delete,
		removeObfRoutes: func(ctx context.Context, comment string) error {
			return a.ndmsCommands.Routes.RemoveOwnHostRoutes(ctx, comment)
		},
		tunnelState: func(ctx context.Context, id string) tunnel.State { return a.tunnelService.GetState(ctx, id).State },
		stopTunnel:  a.tunnelService.Stop,
		warn:        a.bootStepWarn,
	})
}

// removedIntegrationDeps — всё, что нужно чистке остатков удалённой интеграции.
// Пути — поля, чтобы тест работал на временных каталогах.
type removedIntegrationDeps struct {
	dataDir  string // каталог данных awg-manager
	awgmDir  string // /opt/etc/awgm — где лежал файл абонентов FreeTurn
	binDir   string // /opt/bin
	runDir   string // /tmp/awgm
	hookPath string // netfilter.d-хук интеграции

	tunnels  *storage.AWGTunnelStore
	settings *storage.SettingsStore

	// iptables: nil — таблиц нет (или тест без них), чистка правил пропускается.
	iptRun  func(ctx context.Context, args ...string) error
	iptList func(ctx context.Context, args ...string) (string, error)

	// NDMS: список интерфейсов и снос записи OpkgTun по имени.
	listIfaces  func(ctx context.Context) ([]ndms.Interface, error)
	deleteIface func(ctx context.Context, name string) error

	warn func(step, msg string)
}

// cleanRemovedIntegrationsIn — удалённая интеграция, чистим остатки.
//
// Интеграции WDTT и FreeTurn вынесены из awg-manager; у тех, кто обновился
// с версии, где они были, на диске, в процессах и в NDMS остаётся их след.
// Функция снимает его целиком (потеря данных согласована владельцем):
//   - записи туннелей backend=wdtt-raw (через AWGTunnelStore);
//   - файлы состояния (proxy-instances.json, wdtt.json, freeturn.json, версии,
//     каталоги wdtt/ и freeturn/, pid-файлы), бинарники, runtime-каталог, хук;
//   - процессы wdtt-*/freeturn-* — по argv0 из /proc;
//   - записи NDMS OpkgTun с описанием «AWGM WDTT…»;
//   - правила iptables с метками AWGM_WDTT / AWGM_WDTT_LAN, цепочка
//     awgm_wdtt_mangle и правила :53 / FORWARD на интерфейсах интеграции;
//   - ссылки iface:wdtt0 / iface:wdttraw0 в настройках sing-box;
//   - файлы абонентов FreeTurn, на которые указывал proxy-instances.json;
//   - метка zapret-last-running (панель Zapret удалена в 2.22; движок и его
//     файлы чужие и не трогаются).
//   - туннели с обфускатором clusterM (удалён в 2.22) — dropClusterM, его
//     процессы релея, бинарь и файл версии obf-clusterm-version.json.
//
// Туннели с маркерами wdttClientId/freeTurnClientId — во второй половине (cleanRemovedIntegrationsLateIn).
//
// Идемпотентна: на чистой системе ничего не находит. Ошибки только
// журналируются — запуск демона они не останавливают.
func cleanRemovedIntegrationsIn(ctx context.Context, d removedIntegrationDeps) {
	binaries := []string{"wdtt-client", "wdtt-server", "freeturn-client", "freeturn-server"}

	// Записи туннелей — до всего остального: оркестратор и мониторинг
	// читают стор позже и не должны увидеть backend, которого больше нет.
	if d.tunnels != nil {
		list, err := d.tunnels.List()
		if err != nil {
			d.warn("tunnels", err.Error())
		}
		for _, t := range list {
			if t.Backend != "wdtt-raw" {
				continue
			}
			if err := d.tunnels.Delete(t.ID); err != nil {
				d.warn("tunnel "+t.ID, err.Error())
			}
		}
		dropClusterM(d.tunnels, list, d.warn)
	}

	killProcessesByName(append(binaries, clusterMBinary), d.warn)

	var files []string
	files = append(files, freeturnClientsFiles(d)...) // до удаления proxy-instances.json
	for _, b := range append(binaries, clusterMBinary) {
		files = append(files, filepath.Join(d.binDir, b))
	}
	for _, n := range []string{"proxy-instances.json", "wdtt.json", "freeturn.json", "wdtt-version.json", "freeturn-version.json", "obf-clusterm-version.json", "zapret-last-running"} {
		files = append(files, filepath.Join(d.dataDir, n))
	}
	files = append(files, d.hookPath)
	for _, p := range []string{"wdtt-*.pid", "freeturn-*.pid"} {
		m, _ := filepath.Glob(filepath.Join(d.dataDir, "run", p))
		files = append(files, m...)
	}
	for _, f := range files {
		if err := os.Remove(f); err != nil && !os.IsNotExist(err) {
			d.warn("remove "+f, err.Error())
		}
	}
	for _, dir := range []string{d.runDir, filepath.Join(d.dataDir, "wdtt"), filepath.Join(d.dataDir, "freeturn")} {
		if err := os.RemoveAll(dir); err != nil {
			d.warn("remove "+dir, err.Error())
		}
	}

	if d.settings != nil {
		if err := dropWdttIngressRefs(d.settings); err != nil {
			d.warn("settings", err.Error())
		}
	}

	// Интерфейсы NDMS нужны и правилам iptables: правила :53 и FORWARD у
	// интеграции помечены не комментарием, а именем интерфейса.
	var wdttIfaces []ndms.Interface
	if d.listIfaces != nil {
		lctx, cancel := context.WithTimeout(ctx, 15*time.Second)
		defer cancel()
		ifaces, err := d.listIfaces(lctx)
		if err != nil {
			d.warn("ndms list", err.Error())
		}
		for _, i := range ifaces {
			if strings.HasPrefix(i.ID, "OpkgTun") && strings.HasPrefix(i.Description, "AWGM WDTT") {
				wdttIfaces = append(wdttIfaces, i)
			}
		}
	}

	sweepWdttIptables(ctx, d, wdttIfaces)

	for _, i := range wdttIfaces {
		dctx, cancel := context.WithTimeout(ctx, 15*time.Second)
		err := d.deleteIface(dctx, i.ID)
		cancel()
		if err != nil {
			d.warn("ndms delete "+i.ID, err.Error())
		}
	}
}

const (
	wdttComment    = "AWGM_WDTT"     // маскарад и FORWARD сервера; префикс метки ниже
	wdttLANComment = "AWGM_WDTT_LAN" // пары FORWARD peer<->LAN
	wdttPolicyTag  = "AWGM-WDTT-POLICY"
	wdttMSSChain   = "awgm_wdtt_mangle"
)

// sweepWdttIptables снимает живые правила интеграции. Формы взяты из прежней
// чистки самой интеграции WDTT (до #1369): метка сравнивается ЦЕЛИКОМ,
// не подстрокой — AWGM_WDTT является префиксом AWGM_WDTT_LAN. Правила :53 и
// FORWARD ACCEPT меток не несут и находятся по интерфейсу: kernel-имена
// wdtt0/wdttraw0 и OpkgTunN из списка NDMS (имя в нижнем регистре).
func sweepWdttIptables(ctx context.Context, d removedIntegrationDeps, ifaces []ndms.Interface) {
	if d.iptRun == nil || d.iptList == nil {
		return
	}
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()

	mine := []string{"wdtt0", "wdttraw0"}
	for _, i := range ifaces {
		mine = append(mine, strings.ToLower(i.ID))
	}
	onMine := func(f []string) bool {
		for i := 0; i+1 < len(f); i++ {
			if (f[i] == "-i" || f[i] == "-o") && slices.Contains(mine, f[i+1]) {
				return true
			}
		}
		return false
	}
	dport53 := func(f []string) bool {
		for i := 0; i+1 < len(f); i++ {
			if f[i] == "--dport" && f[i+1] == "53" {
				return true
			}
		}
		return false
	}

	sweeps := []struct {
		table, chain string
		doomed       func(f []string) bool
	}{
		{"filter", "FORWARD", func(f []string) bool {
			c := ruleComment(f)
			return c == wdttComment || c == wdttLANComment || (onMine(f) && ruleTarget(f) == "ACCEPT")
		}},
		{"filter", "INPUT", func(f []string) bool { return onMine(f) && dport53(f) }},
		{"nat", "PREROUTING", func(f []string) bool { return onMine(f) && dport53(f) }},
		{"nat", "POSTROUTING", func(f []string) bool { return ruleComment(f) == wdttComment }},
		{"mangle", "PREROUTING", func(f []string) bool {
			t := ruleTarget(f)
			return ruleComment(f) == wdttPolicyTag || (onMine(f) && (t == "MARK" || t == "CONNMARK"))
		}},
	}
	for _, s := range sweeps {
		out, err := d.iptList(ctx, "-t", s.table, "-S", s.chain)
		if err != nil {
			d.warn("iptables list "+s.table+"/"+s.chain, err.Error())
			continue
		}
		for _, line := range strings.Split(out, "\n") {
			f := unquoteFields(strings.Fields(line))
			if len(f) < 2 || f[0] != "-A" || f[1] != s.chain || !s.doomed(f) {
				continue
			}
			// Каждая строка листинга — отдельный -D: он снимает ровно одну копию.
			if err := d.iptRun(ctx, append([]string{"-t", s.table, "-D"}, f[1:]...)...); err != nil {
				d.warn("iptables delete "+s.table+"/"+s.chain, err.Error())
			}
		}
	}

	// Цепочка clamp-MSS с переходом из mangle FORWARD. Переходов могло быть
	// несколько (хук ставил по разу на каждый прогон); -C до -D, чтобы
	// отсутствие правила не читалось как ошибка.
	for n := 0; n < 10 && d.iptRun(ctx, "-t", "mangle", "-C", "FORWARD", "-j", wdttMSSChain) == nil; n++ {
		if err := d.iptRun(ctx, "-t", "mangle", "-D", "FORWARD", "-j", wdttMSSChain); err != nil {
			d.warn("iptables delete mangle/FORWARD", err.Error())
			break
		}
	}
	if _, err := d.iptList(ctx, "-t", "mangle", "-S", wdttMSSChain); err == nil {
		for _, a := range [][]string{{"-F", wdttMSSChain}, {"-X", wdttMSSChain}} {
			if err := d.iptRun(ctx, append([]string{"-t", "mangle"}, a...)...); err != nil {
				d.warn("iptables "+a[0]+" "+wdttMSSChain, err.Error())
			}
		}
	}
}

// unquoteFields снимает кавычки с токенов: iptables -S печатает значение
// --comment то голым словом, то в кавычках, а в -D кавычки без шелла стали бы
// частью комментария.
func unquoteFields(f []string) []string {
	for i, s := range f {
		if len(s) >= 2 && s[0] == '"' && s[len(s)-1] == '"' {
			f[i] = s[1 : len(s)-1]
		}
	}
	return f
}

// ruleComment — значение --comment правила; сверка по полю, не по подстроке.
func ruleComment(f []string) string {
	for i := 0; i+1 < len(f); i++ {
		if f[i] == "--comment" {
			return f[i+1]
		}
	}
	return ""
}

func ruleTarget(f []string) string {
	for i := 0; i+1 < len(f); i++ {
		if f[i] == "-j" {
			return f[i+1]
		}
	}
	return ""
}

// dropWdttIngressRefs убирает из singboxRouter.ingressInterfaces ссылки на
// интерфейсы интеграции (их дописывала привязка серверов firc).
func dropWdttIngressRefs(s *storage.SettingsStore) error {
	stale := func(ref string) bool { return ref == "iface:wdtt0" || ref == "iface:wdttraw0" }
	cur, err := s.Get()
	if err != nil {
		return err
	}
	if !slices.ContainsFunc(cur.SingboxRouter.IngressInterfaces, stale) {
		return nil
	}
	return s.Update(func(st *storage.Settings) error {
		st.SingboxRouter.IngressInterfaces = slices.DeleteFunc(slices.Clone(st.SingboxRouter.IngressInterfaces), stale)
		return nil
	})
}

// freeturnClientsFiles — файлы абонентов серверов FreeTurn из
// proxy-instances.json (instances[].freeturnServer.clientsFile). Только пути
// внутри каталога данных или /opt/etc/awgm: путь в файле мог быть правлен
// руками, и сносить произвольный файл по нему нельзя. Нет файла записей —
// нет и путей: фиксированное имя ft-clients.json не трогаем.
func freeturnClientsFiles(d removedIntegrationDeps) []string {
	data, err := os.ReadFile(filepath.Join(d.dataDir, "proxy-instances.json"))
	if err != nil {
		if !os.IsNotExist(err) {
			d.warn("proxy-instances.json", err.Error())
		}
		return nil
	}
	var f struct {
		Instances []struct {
			FreeTurnServer *struct {
				ClientsFile string `json:"clientsFile"`
			} `json:"freeturnServer"`
		} `json:"instances"`
	}
	if err := json.Unmarshal(data, &f); err != nil {
		d.warn("proxy-instances.json", err.Error())
		return nil
	}
	var out []string
	for _, in := range f.Instances {
		if in.FreeTurnServer == nil || strings.TrimSpace(in.FreeTurnServer.ClientsFile) == "" {
			continue
		}
		p := filepath.Clean(strings.TrimSpace(in.FreeTurnServer.ClientsFile))
		inside := false
		for _, root := range []string{d.dataDir, d.awgmDir} {
			if root != "" && filepath.IsAbs(p) && strings.HasPrefix(p, filepath.Clean(root)+string(filepath.Separator)) {
				inside = true
			}
		}
		if !inside {
			d.warn("clientsFile", "путь вне каталогов данных, пропущен: "+p)
			continue
		}
		out = append(out, p)
	}
	return out
}

// removedIntegrationLateDeps — зависимости второй половины чистки.
type removedIntegrationLateDeps struct {
	tunnelDir    string // каталог записей туннелей
	deleteTunnel func(ctx context.Context, id string) error
	// Туннели со снятым clusterM: host-route релея по подписи, состояние и
	// штатная остановка.
	removeObfRoutes func(ctx context.Context, comment string) error
	tunnelState     func(ctx context.Context, id string) tunnel.State
	stopTunnel      func(ctx context.Context, id string) error
	warn            func(step, msg string)
}

// cleanRemovedIntegrationsLateIn: туннели, заведённые импортом ссылок
// wdtt/freeturn.
//
// Серверы интеграции в awgm-ext.json прежнего AWGM Route здесь не трогаем:
// этот файл — вход переезда (fircmigrate), он сам относит такие серверы
// в serversNotFound отчёта.
//
// Маркеры читаются из СЫРОГО JSON: полей wdttClientId/freeTurnClientId в
// структуре AWGTunnel больше нет. Удаление — штатное (оркестратор: маршруты,
// интерфейс NDMS, запись). Отказ удаления (замок, uplink-страж) только в
// журнал: запись останется и будет подобрана следующим стартом.
func cleanRemovedIntegrationsLateIn(ctx context.Context, d removedIntegrationLateDeps) {
	entries, err := os.ReadDir(d.tunnelDir)
	if err != nil && !os.IsNotExist(err) {
		d.warn("tunnels", err.Error())
	}
	for _, e := range entries {
		if e.IsDir() || !strings.HasSuffix(e.Name(), ".json") {
			continue
		}
		data, err := os.ReadFile(filepath.Join(d.tunnelDir, e.Name()))
		if err != nil {
			continue
		}
		var m struct {
			WdttClientID      string `json:"wdttClientId"`
			FreeTurnClientID  string `json:"freeTurnClientId"`
			Enabled           bool   `json:"enabled"`
			ObfuscatorRemoved string `json:"obfuscatorRemoved"`
		}
		if json.Unmarshal(data, &m) != nil {
			continue
		}
		id := strings.TrimSuffix(e.Name(), ".json")
		if m.ObfuscatorRemoved == "clusterm" {
			settleRemovedClusterM(ctx, d, id, m.Enabled)
		}
		if m.WdttClientID == "" && m.FreeTurnClientID == "" {
			continue
		}
		if err := d.deleteTunnel(ctx, id); err != nil {
			d.warn("tunnel "+id, err.Error())
		}
	}
}

// settleRemovedClusterM доводит на роутере то, что dropClusterM сделал только в
// записи (ранний этап, NDMS ещё не поднят): снимает host-route релея — по
// подписи, адреса в записи больше нет — и останавливает туннель, выключенный в
// панели, но живой в NDMS (его интерфейс смотрит на мёртвый релей и поднялся
// бы после перезагрузки роутера). Повторяется на каждом старте, пока пометка
// не снята сохранением карточки: снятие без своих записей и остановленный
// туннель команд не шлют. Неизвестное состояние (RCI молчит) — без остановки,
// повтор на следующем старте. Сбои — только журнал.
func settleRemovedClusterM(ctx context.Context, d removedIntegrationLateDeps, id string, enabled bool) {
	if err := d.removeObfRoutes(ctx, nwg.ObfRouteComment(id)); err != nil {
		d.warn("clusterm "+id, "маршрут релея: "+err.Error())
	}
	if enabled {
		return
	}
	switch d.tunnelState(ctx, id) {
	case tunnel.StateDisabled, tunnel.StateStopped, tunnel.StateNotCreated, tunnel.StateUnknown:
		return
	}
	if err := d.stopTunnel(ctx, id); err != nil {
		d.warn("clusterm "+id, "остановка: "+err.Error())
	}
}

// killProcessesByName гасит процессы, у которых basename argv0 — одно из имён:
// SIGTERM группе, до 3 с ожидания, затем SIGKILL. Сверка по /proc/<pid>/cmdline
// (childproc.MatchesAnyBinary, fail-closed) — чужой процесс не заденет.
func killProcessesByName(names []string, warn func(step, msg string)) {
	entries, err := os.ReadDir("/proc")
	if err != nil {
		warn("proc", err.Error())
		return
	}
	var pids []int
	for _, e := range entries {
		pid, err := strconv.Atoi(e.Name())
		if err != nil || !childproc.MatchesAnyBinary(pid, names...) {
			continue
		}
		pids = append(pids, pid)
		if err := childproc.TerminateGroup(pid); err != nil {
			warn("terminate "+e.Name(), err.Error())
		}
	}
	for deadline := time.Now().Add(3 * time.Second); time.Now().Before(deadline); time.Sleep(50 * time.Millisecond) {
		alive := false
		for _, pid := range pids {
			alive = alive || childproc.MatchesAnyBinary(pid, names...)
		}
		if !alive {
			return
		}
	}
	for _, pid := range pids {
		if childproc.MatchesAnyBinary(pid, names...) {
			if err := childproc.KillGroup(pid); err != nil {
				warn("kill "+strconv.Itoa(pid), err.Error())
			}
		}
	}
}

// clusterMBinary — релей обфускатора clusterM, удалённого в 2.22.
const clusterMBinary = "awgm-wg-obfuscator-clusterm"

// dropClusterM снимает с туннелей удалённый обфускатор clusterM: реальный
// адрес сервера возвращается в Peer.Endpoint (у такого туннеля там loopback
// релея), туннель выключается — сервер ClusterM без обфускации не ответит, и
// включённый туннель мониторинг перезапускал бы по кругу, — пользователь
// видит пометку ObfuscatorRemoved.
func dropClusterM(store *storage.AWGTunnelStore, list []storage.AWGTunnel, warn func(step, msg string)) {
	for _, t := range list {
		if t.Obfuscator == nil || t.Obfuscator.Flavor != "clusterm" {
			continue
		}
		err := store.Update(t.ID, func(cur *storage.AWGTunnel) error {
			if cur.Obfuscator == nil || cur.Obfuscator.Flavor != "clusterm" {
				return storage.ErrNoChange
			}
			cur.Peer.Endpoint = cur.Obfuscator.Target
			cur.Obfuscator = nil
			cur.Enabled = false
			cur.ObfuscatorRemoved = "clusterm"
			return nil
		})
		if err != nil && !errors.Is(err, storage.ErrNoChange) {
			warn("clusterm "+t.ID, err.Error())
		}
	}
}
