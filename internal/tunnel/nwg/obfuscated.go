package nwg

import (
	"context"
	"fmt"
	"net"
	"strconv"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/payloads"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
)

// ObfRouteComment — подпись наших записей host-route в конфигурации роутера.
// Ею же снимаем: подписал — значит можешь снять ровно свою запись, не трогая
// чужие на том же адресе (command.RemoveOwnHostRoute).
func ObfRouteComment(tunnelID string) string { return "awgm-obfuscator " + tunnelID }

// obfRouteDetailsPrefix — начало StateInfo.Details, когда релей жив, а host-route
// до target поставить не удалось: без него трафик релея уходит в сам туннель.
const obfRouteDetailsPrefix = "маршрут до сервера не поставлен: "

// ObfuscatorRunner — процесс wg-obfuscator на туннель (internal/obfuscator.Runner).
type ObfuscatorRunner interface {
	Start(ctx context.Context, tunnelID string, o *storage.Obfuscator, ip string) error
	Stop(tunnelID string) error
	Alive(tunnelID string) bool
	Backend(tunnelID string) string // "kernel" | "process" | "" (не запущен)
}

func (o *OperatorNativeWG) SetObfuscator(r ObfuscatorRunner) { o.obf = r }

// SetObfuscatorRouteSharing подключает сведения о соседях с тем же IP. Запись
// держит только другой обфусцированный туннель: строка kernel-туннеля своя, в
// ядре, и снятие записи NDMS её не трогает (стенд 5.02, F889). Без проверки Stop одного из двух туннелей с общим target-IP
// снимал бы маршрут, нужный второму.
func (o *OperatorNativeWG) SetObfuscatorRouteSharing(fn func(excludeID, ip string) netutil.RouteHolders) {
	o.obfRouteHolders = fn
}

// removeObfHostRoute снимает host-route, если он не нужен другому туннелю.
//
// wan — интерфейс, под которым запись стоит по нашим данным. Он есть почти
// всегда, и тогда снятие адресуется парой (host, interface), которой запись
// NDMS и ключуется: чужая запись на тот же адрес через другой WAN остаётся
// нетронутой (стенд 5.01). Пустой wan — «не знаем» (первый заход после
// рестарта демона): тогда запись ищется в конфигурации роутера по нашей
// подписи, и снимается только она — статический маршрут пользователя на тот
// же адрес переживает нашу уборку.
func (o *OperatorNativeWG) removeObfHostRoute(ctx context.Context, tunnelID, ip, wan string) error {
	if o.obfRouteHolders != nil && o.obfRouteHolders(tunnelID, ip).Obfuscated {
		o.appLog.Info("obfuscator", tunnelID, "host-route "+ip+" нужен другому туннелю, оставляем")
		return nil
	}
	if wan == "" {
		return o.commands.Routes.RemoveOwnHostRoute(ctx, ip, ObfRouteComment(tunnelID))
	}
	w, _, ok, err := o.queries.Interfaces.Confirm(ctx, wan)
	if err != nil {
		return err
	}
	if !ok {
		// WAN снят: снимать запись нечем — команда по отсутствующему
		// интерфейсу пишет E в журнал ndm (F546).
		return nil
	}
	return o.commands.Routes.RemoveStaticRoute(ctx, command.StaticRouteSpec{
		Host: ip, Interface: w, V6: isV6Literal(ip),
	})
}

// startObfuscated — путь Start для туннеля через релей:
//  1. резолв target (retry + кэш ResolvedEndpointIP);
//  2. процесс релея на 127.0.0.1:LocalPort на этот адрес (Runner.Start идемпотентен);
//  3. NDMS: peer endpoint = loopback, connect via, interface up — но только
//     если интерфейс ещё НЕ поднят на этот самый релей: Start прилетает на
//     каждый WAN-up и на рестарт демона, а батч по живому интерфейсу — churn;
//  4. host-route target/32 через WAN по RCI — трафик релея не должен уйти в
//     сам туннель.
//
// Резолв идёт ДО RCI-команд: на бутe DNS может быть ещё не готов, и отказ не
// должен оставлять поднятый интерфейс без релея. Маршрут ставится ПОСЛЕ батча:
// до него peer.via в RCI показывает прежний WAN, и на failover host-route ушёл
// бы через уже мёртвый канал. При отказе батча маршрута ещё нет — откат
// сводится к остановке релея. Ни ASC, ни kmod-слота у такого туннеля нет:
// WireGuard обычный.
func (o *OperatorNativeWG) startObfuscated(ctx context.Context, stored *storage.AWGTunnel, iface query.Confirmed) error {
	if o.obf == nil {
		return fmt.Errorf("обфускатор не подключён")
	}
	names := NewNWGNames(stored.NWGIndex)
	// Реестр endpoint-стража доводим до определённого состояния, как и
	// соседние start-пути: оставшаяся запись переписала бы loopback-endpoint
	// реальным адресом сервера.
	o.guardUnregister(stored.ID)
	// Адрес прежнего маршрута — до резолва: успешный резолв кладёт новый IP
	// в trackedIP, и разницу уже было бы не увидеть.
	prevIP := o.obfRouteIP(stored)
	// Резолв один раз и ДО релея: релей и host-route обязаны смотреть на один
	// адрес (F482; раньше релей резолвил имя сам, независимо от нас).
	targetIP, err := o.resolveTarget(stored)
	if err != nil {
		return err
	}
	if err := o.obf.Start(ctx, stored.ID, stored.Obfuscator, targetIP); err != nil {
		o.restoreTrackedIP(stored.ID, prevIP)
		return err
	}
	loopback := "127.0.0.1:" + strconv.Itoa(stored.Obfuscator.LocalPort)
	st, ok := o.readObfIfaceState(ctx, names)
	// PeerOnline обязателен: залипший интерфейс (conf=running, пир offline —
	// KN-1910) должен получать батч, иначе он останется мёртвым навсегда.
	alreadyUp := ok && st.Exists && st.ConfLayer == "running" && st.PeerOnline &&
		st.PeerRemoteAddr == "127.0.0.1" && st.PeerRemotePort == stored.Obfuscator.LocalPort
	if alreadyUp {
		o.appLog.Info("start", names.NDMSName, "интерфейс уже поднят на "+loopback+", батч пропущен")
	} else {
		if err := o.SyncAddressMTU(ctx, iface, stored); err != nil {
			o.appLog.Warn("sync-address-mtu", names.NDMSName, "on start: "+err.Error())
		}
		if err := o.SyncDNS(ctx, iface, nil, tunnel.ParseDNSList(stored.Interface.DNS)); err != nil {
			o.appLog.Warn("apply-dns", names.NDMSName, err.Error())
		}
		cmds := []any{
			payloads.CmdWireguardPeerEndpoint(iface, stored.Peer.PublicKey, loopback),
			payloads.CmdWireguardPeerConnect(iface, stored.Peer.PublicKey, stored.ISPInterface),
		}
		if _, err := o.postUpBatch(ctx, iface, true, cmds); err != nil {
			_ = o.obf.Stop(stored.ID)
			o.restoreTrackedIP(stored.ID, prevIP) // F486: маршрут остался под prevIP
			return fmt.Errorf("start obfuscated: %w", err)
		}
	}
	o.moveObfHostRoute(ctx, stored, prevIP, targetIP)
	// Страж следит за target'ом: адрес релею резолвится один раз при старте, и
	// без присмотра смена A-записи оставила бы туннель мёртвым до перезапуска.
	o.guardRegisterRelay(stored, targetIP)
	o.appLog.Info("start", names.NDMSName, fmt.Sprintf("obfuscator %s %s -> %s (%s)",
		stored.Obfuscator.Flavor, loopback, stored.Obfuscator.Target, targetIP))
	return nil
}

// readObfIfaceState — снимок интерфейса по RCI. false = прочитать не удалось
// (транспорт или разбор), и решение принимается как при отсутствии данных.
func (o *OperatorNativeWG) readObfIfaceState(ctx context.Context, names NWGNames) (NWGState, bool) {
	body, err := o.fetchInterfaceRCI(ctx, names.NDMSName, query.SnapshotRecent)
	if err != nil {
		return NWGState{}, false
	}
	st, err := parseRCIInterfaceResponse(body)
	if err != nil {
		return NWGState{}, false
	}
	return st, true
}

// stopObfuscated гасит релей и снимает host-route до target.
func (o *OperatorNativeWG) stopObfuscated(ctx context.Context, stored *storage.AWGTunnel) {
	if o.obf != nil {
		_ = o.obf.Stop(stored.ID)
	}
	o.clearObfRouteErr(stored.ID)
	o.guardUnregister(stored.ID)
	routedWAN := o.obfRoutedWANFor(stored.ID)
	o.clearObfRoutedWAN(stored.ID)
	if ip := o.obfRouteIP(stored); ip != "" {
		if err := o.removeObfHostRoute(ctx, stored.ID, ip, routedWAN); err != nil {
			o.appLog.Warn("stop", stored.ID, "снять host-route "+ip+": "+err.Error())
		}
	}
}

// SyncObfuscator — правка параметров у работающего (или упавшего) релея:
// перезапуск только релея; при смене target — переставить host-route.
// Возвращает IP, под который стоит маршрут: сервис кладёт его в ResolvedEndpointIP,
// иначе после рестарта демона снимать было бы нечего.
func (o *OperatorNativeWG) SyncObfuscator(ctx context.Context, stored *storage.AWGTunnel) (string, error) {
	if o.obf == nil || stored.Obfuscator == nil {
		return "", nil
	}
	prevIP := o.obfRouteIP(stored)
	targetIP, err := o.resolveTarget(stored)
	if err != nil {
		return "", err
	}
	// Порядок тот же, что в startObfuscated и у стража: сначала релей, потом
	// маршрут. Иначе отказ запуска стоил бы команды в NDMS на пустом месте.
	if err := o.obf.Start(ctx, stored.ID, stored.Obfuscator, targetIP); err != nil {
		o.restoreTrackedIP(stored.ID, prevIP)
		// Адрес наружу не отдаём: вызывающий по нему персистит
		// ResolvedEndpointIP, а маршрут на этот адрес мы не поставили —
		// прежняя запись осталась бы на роутере, и снимать её было бы не по
		// чему (тот самый осиротевший host-route, ради которого всё затеяно).
		return "", err
	}
	o.moveObfHostRoute(ctx, stored, prevIP, targetIP)
	o.guardRegisterRelay(stored, targetIP)
	return targetIP, nil
}

// RestartObfuscatorRelay — смена выключателя «ядро/процесс» (спека §4.8):
// перезапустить релей туннеля на бэкенде, который теперь выберет диспетчер
// (он же гасит прежний). Под per-tunnel замком, как страж target'а.
func (o *OperatorNativeWG) RestartObfuscatorRelay(ctx context.Context, tunnelID string) error {
	work := func() error {
		if o.tunnelLookup == nil {
			return nil
		}
		stored, err := o.tunnelLookup(tunnelID)
		if err != nil || stored == nil || stored.Obfuscator == nil {
			return err
		}
		ip, err := o.SyncObfuscator(ctx, stored)
		if err == nil && ip != "" && o.persistResolvedIP != nil {
			o.persistResolvedIP(tunnelID, ip)
		}
		return err
	}
	if o.tunnelLock == nil {
		return work()
	}
	return o.tunnelLock(ctx, tunnelID, "obfuscator-backend", work)
}

// restoreTrackedIP возвращает трекер к адресу, под которым стоит маршрут:
// resolveTarget уже положил туда новый IP, а маршрут на него не встал (релей
// отказал). Иначе следующий старт взял бы новый IP за прежний и не снял бы
// host-route под настоящим прежним — сирота навсегда.
func (o *OperatorNativeWG) restoreTrackedIP(tunnelID, prevIP string) {
	if prevIP != "" {
		o.trackEndpointIP(tunnelID, prevIP)
		return
	}
	o.trackedMu.Lock()
	defer o.trackedMu.Unlock()
	delete(o.trackedIP, tunnelID)
}

// moveObfHostRoute переставляет host-route с прежнего адреса target'а на новый.
// Отказ маршрута Start не валит (на WAN-up туннель всё равно перезапустится),
// но остаётся в реестре причин и доезжает до пользователя через Details.
func (o *OperatorNativeWG) moveObfHostRoute(ctx context.Context, stored *storage.AWGTunnel, prevIP, targetIP string) {
	wan, wanErr := o.obfRouteWAN(ctx, stored)
	// Запись NDMS ключуется парой (host, interface): при смене WAN с прежним
	// адресом старая запись остаётся и ведёт через мёртвый канал, а снять её
	// потом некому — маршрут ставится по новому WAN и расхождения не видно.
	// Сверяемся с тем, что отправили сами (obfRoutedWAN), а не с ActiveWAN:
	// тот держит kernel-имя интерфейса и с именем NDMS не сравним.
	routedWAN := o.obfRoutedWANFor(stored.ID)
	if prevIP != "" && (prevIP != targetIP || (wanErr == nil && routedWAN != wan)) {
		if err := o.removeObfHostRoute(ctx, stored.ID, prevIP, routedWAN); err != nil {
			o.appLog.Warn("obfuscator", stored.ID, "снять прежний host-route "+prevIP+": "+err.Error())
		}
		o.clearObfRoutedWAN(stored.ID)
	}
	if wanErr == nil {
		wanErr = o.addObfHostRoute(ctx, stored, targetIP, wan)
	}
	if wanErr != nil {
		o.appLog.Warn("obfuscator", stored.ID, "host-route до "+targetIP+": "+wanErr.Error())
		o.setObfRouteErr(stored.ID, wanErr.Error())
		return
	}
	o.setObfRoutedWAN(stored.ID, wan)
	o.clearObfRouteErr(stored.ID)
}

// obfRoutedWANFor — WAN, под которым host-route стоит по нашим данным. Пусто =
// не знаем (первый заход после рестарта демона): тогда снимаем вслепую, и
// пустое значение отличается от любого настоящего имени само по себе.
func (o *OperatorNativeWG) obfRoutedWANFor(tunnelID string) string {
	o.obfRouteMu.Lock()
	defer o.obfRouteMu.Unlock()
	return o.obfRoutedWAN[tunnelID]
}

func (o *OperatorNativeWG) setObfRoutedWAN(tunnelID, wan string) {
	o.obfRouteMu.Lock()
	defer o.obfRouteMu.Unlock()
	if o.obfRoutedWAN == nil {
		o.obfRoutedWAN = make(map[string]string)
	}
	o.obfRoutedWAN[tunnelID] = wan
}

func (o *OperatorNativeWG) clearObfRoutedWAN(tunnelID string) {
	o.obfRouteMu.Lock()
	defer o.obfRouteMu.Unlock()
	delete(o.obfRoutedWAN, tunnelID)
}

func (o *OperatorNativeWG) setObfRouteErr(tunnelID, msg string) {
	o.obfRouteMu.Lock()
	defer o.obfRouteMu.Unlock()
	if o.obfRouteErr == nil {
		o.obfRouteErr = make(map[string]string)
	}
	o.obfRouteErr[tunnelID] = msg
}

func (o *OperatorNativeWG) clearObfRouteErr(tunnelID string) {
	o.obfRouteMu.Lock()
	defer o.obfRouteMu.Unlock()
	delete(o.obfRouteErr, tunnelID)
}

func (o *OperatorNativeWG) obfRouteErrFor(tunnelID string) string {
	o.obfRouteMu.Lock()
	defer o.obfRouteMu.Unlock()
	return o.obfRouteErr[tunnelID]
}

// overlayObfuscatorState: WG-интерфейс стоит, релея нет → Broken + причина.
// Релей жив, но host-route до target не встал → состояние прежнее, причина в Details.
func (o *OperatorNativeWG) overlayObfuscatorState(stored *storage.AWGTunnel, info *tunnel.StateInfo) {
	if stored.Obfuscator == nil || o.obf == nil {
		return
	}
	info.RelayBackend = o.obf.Backend(stored.ID)
	switch info.State {
	case tunnel.StateRunning, tunnel.StateStarting, tunnel.StateBroken:
	default:
		return // Stopped/NotCreated — релей к состоянию отношения не имеет
	}
	if !o.obf.Alive(stored.ID) {
		info.State = tunnel.StateBroken
		info.Details = obfuscator.DetailsNotRunning
		return
	}
	// Релей жив, но host-route до сервера не встал — трафик релея уходит в
	// сам туннель. Состояние не меняем (RCI знает лучше), причину показываем.
	if info.State != tunnel.StateBroken {
		if msg := o.obfRouteErrFor(stored.ID); msg != "" {
			info.Details = obfRouteDetailsPrefix + msg
		}
	}
}

// obfSlotPredicate — для classifyNWGState на прошивке без ASC: «на 127.0.0.1:port
// кто-то наш слушает» — kmod-слот (обычный путь) или живой релей этого туннеля.
func (o *OperatorNativeWG) obfSlotPredicate(stored *storage.AWGTunnel) func(port int) bool {
	return func(port int) bool {
		if o.hasProxySlot != nil && o.hasProxySlot(port) {
			return true
		}
		return stored.Obfuscator != nil && o.obf != nil &&
			stored.Obfuscator.LocalPort == port && o.obf.Alive(stored.ID)
	}
}

// resolveTarget — тот же retry + кэш ResolvedEndpointIP, что у обычного
// endpoint'а (resolveEndpointWithFallback): подсовываем target вместо Peer.Endpoint.
// Резолв одноразовый: DDNS у target — зафиксированная потеря первой версии.
func (o *OperatorNativeWG) resolveTarget(stored *storage.AWGTunnel) (string, error) {
	probe := *stored
	probe.Peer.Endpoint = stored.Obfuscator.Target
	ip, _, err := o.resolveEndpointWithFallback(&probe)
	if err != nil {
		return "", fmt.Errorf("resolve target %s: %w", stored.Obfuscator.Target, err)
	}
	return ip, nil
}

// obfRouteWAN — интерфейс, через который ставится host-route: ISPInterface
// туннеля → peer.via из RCI (WAN, которым NDMS реально ведёт пира) → текущий
// дефолтный шлюз. Отказ только если это наш собственный WireguardN (дефолт
// через себя = петля).
func (o *OperatorNativeWG) obfRouteWAN(ctx context.Context, stored *storage.AWGTunnel) (string, error) {
	names := NewNWGNames(stored.NWGIndex)
	wan := strings.TrimSpace(stored.ISPInterface)
	if wan == "" {
		// Свежий запрос: peer.via читается уже после батча, поэтому на
		// failover сюда приходит новый WAN, а не тот, что был до подъёма.
		// Прежняя привязка, ещё стоящая на роутере, выбором NDMS не считается.
		if st, ok := o.readObfIfaceState(ctx, names); ok && st.Exists && !o.boundOnRouter(ctx, names.NDMSName, stored.Peer.PublicKey) {
			wan = st.PeerVia
		}
	}
	if wan == "" {
		var err error
		if wan, err = o.queries.Routes.GetDefaultGatewayInterface(ctx); err != nil {
			return "", fmt.Errorf("default WAN: %w", err)
		}
	}
	if wan == names.NDMSName {
		return "", fmt.Errorf("дефолтный маршрут уже через %s (сам туннель), host-route не ставится", wan)
	}
	return wan, nil
}

// addObfHostRoute: host-форма ip route — {host, interface, auto, comment}, у
// v6-таргета та же запись в форме ipv6 с {prefix: <addr>/128, …} — запись
// NDMS, переживает пересчёт таблицы.
func (o *OperatorNativeWG) addObfHostRoute(ctx context.Context, stored *storage.AWGTunnel, ip, wan string) error {
	// V6 — не украшение: у v6 своя форма (prefix вместо host), и без флага
	// роутер отвечает «invalid destination host», а host-route до target'а
	// релея не встаёт вовсе — трафик релея уходит в сам туннель, то есть
	// в петлю, ради которой маршрут и ставится.
	w, _, ok, err := o.queries.Interfaces.Confirm(ctx, wan)
	if err != nil {
		return err
	}
	if !ok {
		return fmt.Errorf("WAN %s не найден в NDMS", wan)
	}
	return o.commands.Routes.AddStaticRoute(ctx, command.StaticRouteSpec{
		Host: ip, Interface: w, Comment: ObfRouteComment(stored.ID),
		V6: isV6Literal(ip),
	})
}

// obfRouteIP — адрес, под которым стоит host-route: свежий резолв этого запуска,
// иначе сохранённый в записи.
//
// Непригодные для маршрута адреса отсеиваются и здесь, хотя с F230 трекер их
// уже не отдаёт: второй источник — запись туннеля, а в ней 127.0.0.1 мог осесть
// под прежними версиями. Маршрута под таким адресом никогда не было — снимать
// его значит слать в NDMS лишний no-route на собственный loopback.
func (o *OperatorNativeWG) obfRouteIP(stored *storage.AWGTunnel) string {
	for _, candidate := range []string{o.GetTrackedEndpointIP(stored.ID), stored.ResolvedEndpointIP} {
		if ip := net.ParseIP(candidate); ip != nil && !netutil.SkipHostRoute(candidate) {
			return candidate
		}
	}
	return ""
}
