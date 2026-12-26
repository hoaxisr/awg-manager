package nwg

import (
	"context"
	"fmt"
	"net"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/payloads"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
)

// Endpoint-страж для v6-туннелей на ASC-прошивках. NDMS хранит в своём
// конфиге заглушку 127.0.0.1:1 и ПЕРЕЗАПИСЫВАЕТ ею kernel-endpoint при любом
// переприменении конфига: ребут роутера, up/down интерфейса из веба,
// WAN-failover (на ASC делегирован NDMS), рестарт интерфейса его же
// ping-check'ом. Событийной интеграции, покрывающей все эти случаи, нет —
// страж СХОДИТСЯ к желаемому состоянию опросом: каждые guardInterval
// сверяет `wg show <iface> endpoints` с ожидаемым и возвращает endpoint.
// Для hostname-endpoint'ов (DDNS) ожидаемый адрес перерезолвливается на
// каждом проходе — смена адреса за именем доезжает до ядра за один
// интервал; при недоступном DNS страж работает по последнему известному.
// Анти-флап: адрес меняется, только когда текущий выпал из ПОЛНОГО резолва
// имени — round-robin-ротация записей не перекидывает живую сессию.
//
// Реестр живёт в памяти демона и наполняется в startNative; после рестарта
// awgm его восстанавливает Start (EventReconnect для работающих
// ASC-туннелей, EventBoot для v6-туннелей — orchestrator/decide.go).

// guardIntervalDefault — период сверки. Достаточно короткий, чтобы разрыв
// после NDMS-события был минутного масштаба худшего случая у ping-check
// (сам страж и разрывает его порочный цикл «рестарт → заглушка → пинги
// падают → рестарт»).
var guardInterval = 20 * time.Second

// guardActCooldown — минимальный зазор между дорогими операциями стража
// (пересборка kmod-слота, рестарт релея) по одной записи; nudgeCooldown — то
// же для внеочередных проходов по хуку.
var (
	guardActCooldown = 5 * time.Minute
	nudgeCooldown    = 5 * time.Second
	// guardLockWait — сколько страж ждёт занятый per-tunnel замок.
	guardLockWait = 2 * time.Second
)

// guardMode — способ доведения адреса до цели.
type guardMode int

const (
	// guardKernel — писать endpoint прямо в ядро (wg set). Так для v6:
	// NDMS такой endpoint не принимает. Единственный режим с readback —
	// сверка идёт с фактическим `wg show`, поэтому реестр можно двигать
	// заранее, неудачный wg set повторится на следующем проходе.
	guardKernel guardMode = iota
	// guardNDMS — доводить адрес в конфиг NDMS. Так для hostname→v4:
	// владелец конфига здесь NDMS, и он переписывает kernel-endpoint своим
	// значением при каждом переприменении — wg set проиграл бы ему гонку.
	guardNDMS
	// guardKmod — доводить адрес пересборкой слота awg_proxy.ko. Так на
	// proxy-прошивках: в конфиге NDMS там 127.0.0.1:<порт слота>, а
	// реальный адрес живёт в слоте. Трогать ядро по такой записи НЕЛЬЗЯ —
	// wg set увёл бы трафик мимо прокси, без обфускации.
	guardKmod
	// guardRelay — доводить адрес перезапуском обфускатора: target релея
	// лежит в его INI адресом, резолвнутым нами при старте (F482). Смена
	// A-записи доходит до него только рестартом, а host-route до старого
	// адреса надо переставить.
	guardRelay
)

type guardEntry struct {
	iface    string // kernel-имя (nwgN)
	pubkey   string
	endpoint string // последний известный резолв, каноническая форма host:port
	spec     string // endpoint из конфига (hostname:port или литерал) — для перерезолва DDNS
	name     string // NDMS-имя для логов
	// mode — как доводить адрес до цели. Перечисление, а не три флага:
	// общий блок sweep отличает «доводку в ядро» от остальных режимов, и с
	// флагами это было отрицательное условие, которое каждый новый режим
	// обязан дописать в себя (забытый viaRelay стоил отключённого присмотра).
	mode guardMode
	// actedAt — когда по этой записи в последний раз делали дорогую
	// операцию (пересборка слота, рестарт релея). Резолвер, отдающий
	// ротирующее ПОДМНОЖЕСТВО A-записей, иначе рвал бы живую сессию каждый
	// проход: анти-флап считает такой ответ сменой адреса.
	actedAt time.Time
	// warnedNoV4 — адрес, о непригодности которого для NDMS уже
	// предупредили (см. ветку guardNDMS в guardSweep). Без этой памяти
	// предупреждение печаталось бы каждые guardInterval.
	warnedNoV4 string
	// paused — пира этой записи сейчас меняют (guardPause): страж не
	// действует, см. guardCurrent.
	paused bool
}

// guardModeForEndpoint решает, как страж следит за endpoint'ом:
// v6 — доводкой в ядро (NDMS его не принимает), hostname→v4 — доводкой в
// конфиг NDMS (адрес за именем может смениться, а NDMS хранит литерал),
// v4-литерал — никак, резолвить нечего.
func guardModeForEndpoint(endpoint string, kernelV6 bool) (guard bool, mode guardMode) {
	if kernelV6 {
		return true, guardKernel
	}
	host, ok := splitEndpointHost(endpoint)
	if !ok || net.ParseIP(host) != nil {
		return false, guardKernel
	}
	return true, guardNDMS
}

// guardSyncKmodEntry ставит (или снимает) kmod-запись стража по текущему
// endpoint'у туннеля. Следим за РЕАЛЬНЫМ адресом сервера: 127.0.0.1:<порт
// слота> — внутренняя деталь, её держит SyncKmodSlot. Звать только оттуда,
// где слот только что собран или подтверждён живым: там регистрация не
// гонится со Stop и не воскрешает запись остановленного туннеля.
func (o *OperatorNativeWG) guardSyncKmodEntry(stored *storage.AWGTunnel, endpointIP string, endpointPort int) {
	if guard, _ := guardModeForEndpoint(stored.Peer.Endpoint, false); !guard {
		o.guardUnregister(stored.ID)
		return
	}
	names := NewNWGNames(stored.NWGIndex)
	o.guardRegister(stored.ID, guardEntry{
		iface:    names.IfaceName,
		pubkey:   stored.Peer.PublicKey,
		endpoint: net.JoinHostPort(endpointIP, strconv.Itoa(endpointPort)),
		spec:     stored.Peer.Endpoint,
		name:     names.NDMSName,
		mode:     guardKmod,
	})
}

func (o *OperatorNativeWG) guardRegister(id string, e guardEntry) {
	o.guardMu.Lock()
	if o.guard == nil {
		o.guard = make(map[string]guardEntry)
	}
	o.guard[id] = e
	// Канал внеочередных проходов заводим здесь же: оператор могли собрать
	// литералом, минуя NewOperator (тесты соседних пакетов), и тогда пинок
	// уходил бы в никуда.
	if o.guardNudge == nil {
		o.guardNudge = make(chan struct{}, 1)
	}
	nudge := o.guardNudge
	o.guardMu.Unlock()
	o.guardOnce.Do(func() {
		o.guardCtx, o.guardCancel = context.WithCancel(context.Background())
		o.guardDone = make(chan struct{})
		go o.guardLoop(nudge)
	})
}

func (o *OperatorNativeWG) guardUnregister(id string) {
	o.guardMu.Lock()
	delete(o.guard, id)
	o.guardMu.Unlock()
}

func (o *OperatorNativeWG) guardGet(id string) (guardEntry, bool) {
	o.guardMu.Lock()
	defer o.guardMu.Unlock()
	e, ok := o.guard[id]
	return e, ok
}

// guardCurrent — запись стража всё ещё та, что в снимке e, и её пира не меняют.
func (o *OperatorNativeWG) guardCurrent(id string, e guardEntry) bool {
	cur, ok := o.guardGet(id)
	return ok && !cur.paused && cur.mode == e.mode && cur.pubkey == e.pubkey && cur.iface == e.iface && cur.spec == e.spec
}

// guardPause останавливает стража на время замены пира: по прежней записи он
// вернул бы снятого пира или прежний адрес. Новая запись (Register, Replace)
// приходит уже без паузы; прежнюю, если она осталась, отпускает resume.
func (o *OperatorNativeWG) guardPause(id string) (resume func()) {
	set := func(paused bool) {
		o.guardMu.Lock()
		defer o.guardMu.Unlock()
		if e, ok := o.guard[id]; ok {
			e.paused = paused
			o.guard[id] = e
		}
	}
	set(true)
	return func() { set(false) }
}

// guardReplaceIfPresent обновляет запись, только если туннель всё ещё в
// реестре: параллельный Stop/Delete (оркестратор — другой лок-домен, чем
// service.Update) мог снять его со стражи, и безусловный register воскресил
// бы запись навсегда. Возвращает, была ли запись заменена.
func (o *OperatorNativeWG) guardReplaceIfPresent(id string, e guardEntry) bool {
	o.guardMu.Lock()
	defer o.guardMu.Unlock()
	if _, ok := o.guard[id]; !ok {
		return false
	}
	o.guard[id] = e
	return true
}

// guardUpdateEndpoint обновляет ожидаемый endpoint записи, только если она
// всё ещё в реестре И несёт тот же spec: иначе гонка со Stop/Delete
// воскресила бы удалённую запись, а гонка с SyncPeer (сменил spec) —
// затёрла бы свежий endpoint резолвом СТАРОГО имени.
// acted=true дополнительно отмечает момент дорогой операции — от него
// считается guardActCooldown.
func (o *OperatorNativeWG) guardUpdateEndpoint(id, spec, endpoint string, acted bool) {
	o.guardMu.Lock()
	defer o.guardMu.Unlock()
	if e, ok := o.guard[id]; ok && e.spec == spec {
		e.endpoint = endpoint
		// Реестр встал на годный адрес — прошлое предупреждение о
		// непригодном больше не актуально.
		e.warnedNoV4 = ""
		if acted {
			e.actedAt = time.Now()
		}
		o.guard[id] = e
	}
}

// guardMarkWarnedNoV4 запоминает адрес, о непригодности которого для NDMS уже
// сказано в журнале. Условия те же, что у guardUpdateEndpoint: запись на месте
// и spec не сменился.
func (o *OperatorNativeWG) guardMarkWarnedNoV4(id, spec, endpoint string) {
	o.guardMu.Lock()
	defer o.guardMu.Unlock()
	if e, ok := o.guard[id]; ok && e.spec == spec {
		e.warnedNoV4 = endpoint
		o.guard[id] = e
	}
}

func (o *OperatorNativeWG) guardLoop(nudge <-chan struct{}) {
	defer close(o.guardDone)
	ticker := time.NewTicker(guardInterval)
	defer ticker.Stop()
	var lastNudge time.Time
	for {
		select {
		case <-ticker.C:
			o.guardSweep(o.guardCtx)
		case <-nudge:
			// Прореживаем здесь, в единственной горутине стража: проход
			// стоит резолва на каждую запись, а разбудить нас может кто
			// угодно в локальной сети — хук публичный.
			if time.Since(lastNudge) < nudgeCooldown {
				continue
			}
			lastNudge = time.Now()
			o.guardSweep(o.guardCtx)
		case <-o.guardCtx.Done():
			return
		}
	}
}

// Close останавливает guardLoop (обрывая и sweep в полёте) и ждёт его
// выхода; страж после этого не поднимется — guardRegister лишь наполняет
// реестр. Прод зовёт из shutdown-хука, тесты — из t.Cleanup: без него
// горутина стража переживает владельца (goleak, F150).
func (o *OperatorNativeWG) Close() {
	o.guardOnce.Do(func() {})
	if o.guardCancel == nil {
		return
	}
	o.guardCancel()
	<-o.guardDone
}

// guardSweep — один проход сверки. Вынесен из цикла ради тестов.
func (o *OperatorNativeWG) guardSweep(ctx context.Context) {
	o.guardMu.Lock()
	entries := make(map[string]guardEntry, len(o.guard))
	for id, e := range o.guard {
		entries[id] = e
	}
	o.guardMu.Unlock()
	if len(entries) == 0 {
		return
	}

	for id, e := range entries {
		// Hostname-spec (DDNS): перерезолвить — адрес мог смениться, а
		// kernel WG сам за чужим DNS не следит. Анти-флап: endpoint
		// меняется, только когда текущий адрес ВЫПАЛ из полного резолва
		// имени — ротация round-robin-записей не дёргает живую сессию.
		// Ошибка резолва не фатальна: работаем по последнему известному.
		expected := e.endpoint
		if host, ok := splitEndpointHost(e.spec); ok && net.ParseIP(host) == nil {
			if ips, rerr := lookupAllWithTimeout(host, resolveAttemptTimeout); rerr == nil && len(ips) > 0 {
				curHost, _, splitErr := net.SplitHostPort(expected)
				if splitErr != nil || !ipInList(curHost, ips) {
					if _, port, perr := net.SplitHostPort(e.spec); perr == nil {
						fresh := net.JoinHostPort(pickEndpointIP(ips), port)
						prev := expected // для лога: «был» обязан печатать старое
						expected = fresh
						if e.mode == guardKernel {
							// Только чистый v6-режим: сверка идёт с
							// фактическим wg show, поэтому реестр можно
							// двигать сразу — упавший wg set повторится на
							// следующем проходе. У viaNDMS и viaKmod
							// readback'а нет, они сверяются с самим реестром:
							// преждевременная запись навсегда увела бы их в
							// `continue` после первой же неудачи. Условие
							// положительное: новый режим попадает в безопасную
							// ветку сам, его не надо дописывать сюда.
							o.appLog.Info("endpoint-guard", e.name,
								fmt.Sprintf("%s резолвится в новый адрес: %s (был %s)", e.spec, fresh, prev))
							o.guardUpdateEndpoint(id, e.spec, fresh, false)
						}
					}
				}
			}
		}
		if e.mode == guardNDMS {
			// v4: адрес живёт в конфиге NDMS. Команду шлём только на
			// смену резолва — иначе каждый проход переписывал бы конфиг.
			if expected == e.endpoint {
				continue
			}
			// NDMS не принимает IPv6 в peer-командах (шапка sync.go): если у
			// имени пропала A-запись и остался только AAAA, слать нечего —
			// Post отвалится, реестр не сдвинется, и так каждый проход.
			// Предупреждаем один раз на адрес; вернётся A-запись — страж
			// увидит смену и доведёт её как обычно.
			if !endpointIsIPv4(expected) {
				if e.warnedNoV4 != expected {
					o.appLog.Warn("endpoint-guard", e.name,
						fmt.Sprintf("%s резолвится только в IPv6 (%s) — NDMS такой endpoint не принимает, адрес не обновлён", e.spec, expected))
					o.guardMarkWarnedNoV4(id, e.spec, expected)
				}
				continue
			}
			// Перепроверка перед записью — паритет с v6-веткой ниже.
			// Гонка со Stop/Delete/SyncPeer здесь опаснее, чем там:
			// wg set правит эфемерное состояние ядра, а это — конфиг
			// NDMS, который переживёт и рестарт, и ребут.
			if !o.guardCurrent(id, e) {
				continue
			}
			// Команда по снятому интерфейсу создала бы его заново (F546).
			// Список не прочитан — следующий проход; снят — запись стража
			// бессмысленна, Start зарегистрирует заново.
			iface, _, present, err := o.queries.Interfaces.Confirm(ctx, e.name)
			if err != nil {
				continue
			}
			if !present {
				o.guardUnregister(id)
				o.appLog.Warn("endpoint-guard", e.name, "интерфейса нет в NDMS — endpoint-страж снят")
				continue
			}
			if _, err := o.transport.Post(ctx, payloads.CmdWireguardPeerEndpoint(iface, e.pubkey, expected)); err != nil {
				o.appLog.Warn("endpoint-guard", e.name, "обновление endpoint в NDMS не удалось: "+err.Error())
				continue
			}
			// Команда мимо координатора: сохранение заказываем сами (F982).
			o.commands.Save.Request()
			// Реестр двигаем только после успеха: иначе неудачный Post
			// потерял бы смену адреса до перезапуска демона.
			o.guardUpdateEndpoint(id, e.spec, expected, false)
			o.appLog.Info("endpoint-guard", e.name,
				fmt.Sprintf("%s сменил адрес — в NDMS выставлен %s", e.spec, expected))
			continue
		}
		// Дорогие режимы рвут живую сессию (новый listen-порт слота, рестарт
		// релея). Выдержка общая: у kmod та же уязвимость к резолверу,
		// отдающему ротирующее подмножество записей.
		if expected != e.endpoint && (e.mode == guardKmod || e.mode == guardRelay) &&
			!e.actedAt.IsZero() && time.Since(e.actedAt) < guardActCooldown {
			continue
		}
		if e.mode == guardRelay {
			o.syncRelayTarget(ctx, id, e, expected)
			continue
		}
		if e.mode == guardKmod {
			// Proxy-путь: адресом владеет слот awg_proxy.ko, а в
			// kernel-endpoint'е стоит 127.0.0.1:<порт слота>. Слот
			// пересобирается только на смену резолва — операция рвёт
			// соединение (новый listen-порт), впустую её гонять нельзя.
			if expected == e.endpoint {
				continue
			}
			if o.tunnelLookup == nil {
				continue
			}
			// Перепроверка перед дорогой операцией — как в двух ветках выше.
			if !o.guardCurrent(id, e) {
				continue
			}
			stored, lookupErr := o.tunnelLookup(id)
			if lookupErr != nil || stored == nil {
				o.appLog.Warn("endpoint-guard", e.name, "туннель не найден в хранилище — слот не пересобран")
				continue
			}
			if err := o.SyncKmodSlot(ctx, stored); err != nil {
				o.appLog.Warn("endpoint-guard", e.name, "пересборка kmod-слота не удалась: "+err.Error())
				continue
			}
			o.guardUpdateEndpoint(id, e.spec, expected, true)
			o.appLog.Info("endpoint-guard", e.name,
				fmt.Sprintf("%s сменил адрес — kmod-слот пересобран на %s", e.spec, expected))
			continue
		}
		bin := wgToolLookup()
		if bin == "" {
			continue
		}
		out, err := wgToolOutput(ctx, bin, "show", e.iface, "endpoints")
		if err != nil {
			// Интерфейс может отсутствовать переходно (пересоздание) —
			// не шумим, следующий проход разберётся.
			o.appLog.Full("endpoint-guard", e.name, "wg show: "+err.Error())
			continue
		}
		if wgShowHasEndpoint(out, e.pubkey, expected) {
			continue
		}
		// Перепроверка прямо перед wg set: параллельный Stop/Delete/SyncPeer
		// мог удалить или заменить запись, пока sweep резолвил и читал
		// wg show — wg set по устаревшей записи воскресил бы удалённого
		// пира (wg set создаёт пира, если ключа на интерфейсе нет).
		if !o.guardCurrent(id, e) {
			continue
		}
		if err := wgToolRun(ctx, bin, "set", e.iface, "peer", e.pubkey, "endpoint", expected); err != nil {
			o.appLog.Warn("endpoint-guard", e.name, "восстановление endpoint не удалось: "+err.Error())
			continue
		}
		o.appLog.Info("endpoint-guard", e.name,
			fmt.Sprintf("kernel-endpoint слетел (NDMS переприменил конфиг или сменился DDNS-адрес) — выставлен %s на %s", expected, e.iface))
	}
}

// guardLookupIPs — полный резолв имени (все A/AAAA) для анти-флапа.
// Переопределяется в тестах.
var guardLookupIPs = netutil.LookupAllIPs

// lookupAllWithTimeout ограничивает guardLookupIPs таймаутом (у net.LookupIP
// без контекста собственного дедлайна нет).
func lookupAllWithTimeout(host string, timeout time.Duration) ([]string, error) {
	type result struct {
		ips []string
		err error
	}
	ch := make(chan result, 1)
	go func() {
		ips, err := guardLookupIPs(host)
		ch <- result{ips, err}
	}()
	select {
	case r := <-ch:
		return r.ips, r.err
	case <-time.After(timeout):
		return nil, fmt.Errorf("resolve %s: timeout after %s", host, timeout)
	}
}

// ipInList — адрес входит в список (сравнение через ParseIP: разные
// текстовые записи одного адреса равны).
func ipInList(ip string, ips []string) bool {
	parsed := net.ParseIP(ip)
	if parsed == nil {
		return false
	}
	for _, s := range ips {
		if other := net.ParseIP(s); other != nil && other.Equal(parsed) {
			return true
		}
	}
	return false
}

// endpointIsIPv4 — в endpoint'е «host:port» стоит IPv4-литерал.
func endpointIsIPv4(endpoint string) bool {
	host, _, err := net.SplitHostPort(endpoint)
	if err != nil {
		return false
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.To4() != nil
}

// pickEndpointIP выбирает адрес из полного резолва с тем же предпочтением
// v4, что и netutil.ResolveHost — семейство endpoint'а не должно зависеть
// от того, каким путём (Start или страж) он получен.
func pickEndpointIP(ips []string) string {
	for _, s := range ips {
		if ip := net.ParseIP(s); ip != nil && ip.To4() != nil {
			return s
		}
	}
	return ips[0]
}

// wgShowHasEndpoint парсит вывод `wg show <iface> endpoints`
// (строки "PUBKEY\tENDPOINT") и сверяет endpoint нужного пира.
func wgShowHasEndpoint(out, pubkey, endpoint string) bool {
	for _, line := range strings.Split(out, "\n") {
		fields := strings.Fields(line)
		if len(fields) >= 2 && fields[0] == pubkey {
			return fields[1] == endpoint
		}
	}
	return false
}

// NudgeEndpointGuard просит стража пройтись вне очереди. Повод внешний —
// смена адреса WAN (хук ifipchanged): ждать до тика незачем. Частоту
// ограничивает сам цикл (см. guardLoop): хук публичный и без авторизации.
func (o *OperatorNativeWG) NudgeEndpointGuard() {
	o.guardMu.Lock()
	nudge := o.guardNudge
	o.guardMu.Unlock()
	if nudge == nil {
		return // стража ещё нет — будить некого
	}
	select {
	case nudge <- struct{}{}:
	default: // проход уже запланирован — второй не нужен
	}
}
