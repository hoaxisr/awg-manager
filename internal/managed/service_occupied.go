package managed

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net"
	"slices"
	"sort"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/peersubnet"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/netif"
)

// PeerRef — правимый пир: его собственные сети (allow-ips на роутере и
// RemoteSubnets в хранилище) занятыми не считаются. Пустой — никого не исключать.
type PeerRef struct{ Iface, PubKey string }

func peerName(desc, pubkey string) string {
	if desc != "" {
		return desc
	}
	return shortKey(pubkey)
}

func peerLabel(desc, pubkey, iface string) string {
	return fmt.Sprintf("пир «%s» сервера %s", peerName(desc, pubkey), iface)
}

// OccupiedSubnets — снимок занятых IPv4-сетей для peersubnet.ValidateRemoteSubnets
// (спека 4.2 шаг 1, решение 11.5): сети всех интерфейсов роутера с адресом
// (подсети WG-серверов и LAN в том числе), allow-ips пиров всех WG-серверов
// (кроме их /32 внутри подсети своего сервера — те покрыты ею), статические
// маршруты через другие интерфейсы, RemoteSubnets пиров из хранилища, которые
// есть на роутере.
// Любой отказ чтения — отказ целиком: «занятых нет» на лежащем RCI
// пропустило бы пересечение.
//
// Сервер = системный, помеченный в панели (ServerInterfaces), встроенный
// (по описанию, как в списке серверов), или managed.
// Прочие WG-интерфейсы — клиентские туннели: их пир держит 0.0.0.0/0 и
// занял бы всё. allow-ips читаются по серверу свежо (rc мимо кэша), а не из
// WGServers.List: тот сбой чтения молча превращает в «сетей у пира нет».
//
// Вызывается правкой сетей пира на сервере exclude.Iface (системный путь, под
// блокировкой F508): наши маршруты пиров без записи на этом сервере
// снимаются (dropOrphanRoutes).
func (s *Service) OccupiedSubnets(ctx context.Context, exclude PeerRef) ([]peersubnet.Occupied, error) {
	snap, c, ok, err := s.occupiedSnapshot(ctx, exclude.Iface)
	if err != nil {
		return nil, err
	}
	if ok {
		snap = s.dropOrphanRoutes(ctx, snap, c)
	}
	return snap.without(exclude), nil
}

// dropOrphanRoutes снимает с роутера наши маршруты пиров без записи (метка
// awgm-peer:, пира в хранилище нет — двойной сбой отката) на интерфейсе
// операции и убирает их из снимка: маршрут наш по метке, а держать сеть
// занятой без способа снять её из панели нельзя (F529, решение владельца
// 14.10). Снимается только запись с этой меткой; отказ — сеть остаётся
// занятой, причина в журнале. Сироты других серверов не трогаются.
func (s *Service) dropOrphanRoutes(ctx context.Context, snap occupiedSnap, iface query.Confirmed) occupiedSnap {
	var router peersubnet.Router
	out := make(occupiedSnap, 0, len(snap))
	for _, e := range snap {
		if e.orphanComment == "" || e.iface != iface.Name() {
			out = append(out, e)
			continue
		}
		if router == nil {
			r, err := s.peerRouter()
			if err != nil {
				out = append(out, e)
				continue
			}
			router = r
		}
		if _, err := router.RemoveOwnNetworkRoute(ctx, e.Net, iface, e.orphanComment); err != nil {
			s.appLog.Warn("peer-subnets", iface.Name(), fmt.Sprintf("маршрут %s (%s) без записи пира не снят: %v", e.Net, e.orphanComment, err))
			out = append(out, e)
			continue
		}
		s.appLog.Info("peer-subnets", iface.Name(), fmt.Sprintf("снят маршрут %s (%s) без записи пира", e.Net, e.orphanComment))
	}
	return out
}

// occupiedEntry — занятая сеть и её владелец: пир (iface, pubkey) или
// статический маршрут через iface (route); сеть интерфейса — без владельца.
type occupiedEntry struct {
	peersubnet.Occupied
	iface, pubkey string
	route         bool
	// orphanComment — метка нашего маршрута пира без записи (F529): сеть
	// занята, а снять маршрут вправе операция на том же интерфейсе.
	orphanComment string
	// off — подсеть выключенного интерфейса (usedSubnet.off).
	off bool
}

// occupiedSnap — все занятые сети роутера и записей; исключение правимого
// пира — на выдаче (without), поэтому снимок годится на несколько пиров
// одного потока (восстановление сервера).
type occupiedSnap []occupiedEntry

// working — без подсетей выключенных интерфейсов: восстановлению они не помеха
// (см. workingNeighbour).
func (sn occupiedSnap) working() occupiedSnap {
	return slices.DeleteFunc(slices.Clone(sn), func(e occupiedEntry) bool { return e.off })
}

// without — занятые сети без собственных сетей пира ex. Статические маршруты
// через интерфейс правимого пира не в счёт — чужую запись (N, I) на нём сверка
// и так не перекрывает и своей не считает. Маршрут «без записи пира» с меткой
// самого ex — его собственный (восстановление сервера: пира ещё нет на
// роутере, а его маршрут пережил), сверка его переиспользует (F529). Подсеть
// выключенного интерфейса, с которой сети ex уже пересекаются, — тоже: иначе
// из-за неё не прошла бы ни одна правка пира (форма шлёт сети всегда).
func (sn occupiedSnap) without(ex PeerRef) []peersubnet.Occupied {
	var out []peersubnet.Occupied
	own := ""
	if ex.PubKey != "" {
		own = peersubnet.RouteComment(ex.PubKey)
	}
	held := func(e occupiedEntry) bool {
		return slices.ContainsFunc(sn, func(o occupiedEntry) bool {
			return ex.PubKey != "" && o.iface == ex.Iface && o.pubkey == ex.PubKey && peersubnet.Overlaps(o.Net, e.Net)
		})
	}
	for _, e := range sn {
		if e.off && held(e) {
			continue
		}
		if e.route && e.iface == ex.Iface || !e.route && e.pubkey != "" && e.iface == ex.Iface && e.pubkey == ex.PubKey ||
			e.orphanComment != "" && e.orphanComment == own && e.iface == ex.Iface {
			continue
		}
		out = append(out, e.Occupied)
	}
	// Источники — карты: без сортировки текст ошибки о пересечении называл бы
	// то одну, то другую занятую сеть.
	sort.SliceStable(out, func(i, j int) bool {
		if c := bytes.Compare(out[i].Net.IP.To4(), out[j].Net.IP.To4()); c != 0 {
			return c < 0
		}
		return out[i].Label < out[j].Label
	})
	return out
}

// occupiedSnapshot читает всё для OccupiedSubnets ОДНИМ списком интерфейсов
// (F552: прежде — список плюс по списку на каждый сервер) и ОДНИМ деревом rc
// (F546: прежде — rc по имени на каждый сервер). Кандидаты и подтверждение —
// из одного списка (ConfirmAll): сервер, которого карта не знала (потерян
// ifcreated), подтверждается тем же чтением.
//
// iface — сервер вызывающего: его доказательство из того же списка
// (ok=false — интерфейса нет); "" — не нужно.
func (s *Service) occupiedSnapshot(ctx context.Context, iface string) (occupiedSnap, query.Confirmed, bool, error) {
	if s.queries == nil || s.queries.Interfaces == nil || s.queries.WGServers == nil || s.queries.StaticRoutes == nil {
		return nil, query.Confirmed{}, false, fmt.Errorf("ndms queries not wired")
	}
	// Записи читаются геттерами, которые отказ чтения настроек глотают
	// (GetServerInterfaces → nil): «серверов и сетей в записях нет» пропустило
	// бы пересечение. Отказ — здесь, до них (T6).
	if _, err := s.settings.Get(); err != nil {
		return nil, query.Confirmed{}, false, fmt.Errorf("настройки панели не прочитаны: %w", err)
	}
	// Подсети серверов в создании или правке (F554) — до списка, по правилу
	// validateServerParams: снявшая резервацию операция в списке уже видна.
	inflight, _ := s.reservations()
	// Подтверждение — только свежим списком: пропущенный хук не выкидывает
	// существующий сервер из проверки (T6). Кандидаты — все записи того же
	// списка: отдельное чтение карты перед ним (по метке «грязно» после нашей
	// записи) было бы вторым списком подряд.
	confirmed, err := s.queries.Interfaces.ConfirmAll(ctx)
	if err != nil {
		return nil, query.Confirmed{}, false, fmt.Errorf("список интерфейсов не прочитан: %w", err)
	}
	// Карта только что взята из этого списка.
	ifaces, err := s.queries.Interfaces.List(ctx)
	if err != nil {
		return nil, query.Confirmed{}, false, fmt.Errorf("список интерфейсов не прочитан: %w", err)
	}
	var out occupiedSnap
	for _, u := range inflight {
		out = append(out, occupiedEntry{Occupied: peersubnet.Occupied{Net: u.cidr, Label: u.label}})
	}
	// Тот же набор, что показывает список серверов (listServers): помеченные,
	// встроенный «Wireguard VPN Server» (обычно не помечен) и managed.
	servers := map[string]bool{}
	for _, i := range ifaces {
		if strings.EqualFold(i.Type, "Wireguard") && i.Description == ndms.BuiltInVPNServerDescription {
			servers[i.ID] = true
		}
	}
	for _, id := range s.settings.GetServerInterfaces() {
		servers[id] = true
	}
	for _, sv := range s.settings.GetManagedServers() {
		servers[sv.InterfaceName] = true
	}
	// onRouter — ключи пиров прочитанных серверов (одно свежее дерево rc на
	// все): сети записи пира, снятого с роутера, на роутере не стоят.
	// Пометка пережила интерфейс (удалён в веб-морде): роутер ответил списком
	// без него — пиров, занимающих сети, нет. Не fail-open.
	read := map[string]query.Confirmed{}
	for id := range servers {
		if c, ok := confirmed[id]; ok {
			read[id] = c
		}
	}
	peersByID, err := s.queries.WGServers.PeersRCEach(ctx, read)
	if err != nil {
		return nil, query.Confirmed{}, false, err
	}
	// После чтения пиров: адреса выключенных берутся из того же дерева rc.
	used, err := s.usedSubnetsOf(ctx, ifaces, "")
	if err != nil {
		return nil, query.Confirmed{}, false, err
	}
	subnetByID := map[string]*net.IPNet{}
	for _, u := range used {
		out = append(out, occupiedEntry{Occupied: peersubnet.Occupied{Net: u.cidr, Label: "интерфейс " + u.label}, off: u.off})
		subnetByID[u.id] = u.cidr
	}
	onRouter := map[string]map[string]bool{}
	for id, peers := range peersByID {
		srvNet := subnetByID[id]
		onRouter[id] = make(map[string]bool, len(peers))
		for _, p := range peers {
			onRouter[id][p.PublicKey] = true
			for _, a := range p.AllowedIPs {
				_, n, err := net.ParseCIDR(a)
				if err != nil || n.IP.To4() == nil {
					continue
				}
				if ones, bits := n.Mask.Size(); ones == bits && srvNet != nil && srvNet.Contains(n.IP) {
					continue
				}
				out = append(out, occupiedEntry{Occupied: peersubnet.Occupied{Net: n, Label: peerLabel(p.Description, p.PublicKey, id)}, iface: id, pubkey: p.PublicKey})
			}
		}
	}
	// Статические маршруты через другие интерфейсы: сеть за клиентом поверх
	// такой записи молча дала бы второй маршрут на ту же сеть. Свои (метка
	// awgm-peer:) учтены ниже, через RemoteSubnets пиров, — второй раз не
	// считаются; но только те, чей пир там действительно учтён: маршрут
	// пира без записи (двойной сбой отката) стоит на роутере и сеть занимает
	// (F529). Маршрут по умолчанию пересекался бы с любой сетью — пропускается.
	routes, err := s.queries.StaticRoutes.Fetch(ctx)
	if err != nil {
		return nil, query.Confirmed{}, false, fmt.Errorf("статические маршруты не прочитаны: %w", err)
	}
	var ownRoutes []occupiedEntry
	for _, e := range routes {
		if strings.HasPrefix(e.Comment, peersubnet.RouteCommentPrefix) {
			// В метке — только начало ключа (RouteComment): сверка с пирами
			// записи — по той же метке, а не по ключу.
			if n := e.IPv4Net(); n != nil {
				ownRoutes = append(ownRoutes, occupiedEntry{Occupied: peersubnet.Occupied{Net: n,
					Label: fmt.Sprintf("маршрут %s через %s без записи пира", e.Comment, e.Interface)},
					iface: e.Interface, orphanComment: e.Comment})
			}
			continue
		}
		n := e.IPv4Net()
		if n == nil {
			continue
		}
		if ones, _ := n.Mask.Size(); ones == 0 {
			continue
		}
		label := "маршрут через " + e.Interface
		if e.Interface == "" {
			// Запись без интерфейса (через шлюз) — допущение, на стенде не видели.
			label = "статический маршрут через шлюз"
		}
		out = append(out, occupiedEntry{Occupied: peersubnet.Occupied{Net: n, Label: label}, iface: e.Interface, route: true})
	}
	exists := make(map[string]bool, len(ifaces))
	for _, i := range ifaces {
		exists[i.ID] = true
	}
	counted := map[string]bool{} // iface\x00метка маршрута пиров, чьи сети учтены записью
	appendStored := func(subnets []string, iface, pub, label string) {
		counted[iface+"\x00"+peersubnet.RouteComment(pub)] = true
		for _, sn := range subnets {
			if _, n, err := net.ParseCIDR(sn); err == nil {
				out = append(out, occupiedEntry{Occupied: peersubnet.Occupied{Net: n, Label: label}, iface: iface, pubkey: pub})
			}
		}
	}
	// Пир записи, которого нет на роутере (снят в веб-морде), сетей не
	// занимает: его RemoteSubnets на роутере не стоят, а запись остаётся —
	// удалить её вправе только владелец. Решение — по снимку выше: интерфейса
	// нет — пиров нет; сервер прочитан и ключа в нём нет — пира нет; сервер
	// не читался (интерфейс есть, но не в наборе серверов) — считаем занятым.
	stored := func(iface, pub string) bool {
		if !exists[iface] {
			return false
		}
		keys, read := onRouter[iface]
		return !read || keys[pub]
	}
	for _, sv := range s.settings.GetManagedServers() {
		for _, p := range sv.Peers {
			if stored(sv.InterfaceName, p.PublicKey) {
				appendStored(p.RemoteSubnets, sv.InterfaceName, p.PublicKey, peerLabel(p.Description, p.PublicKey, sv.InterfaceName))
			}
		}
	}
	for serverID, peers := range s.settings.GetServerPeerSecrets() {
		for pub, sec := range peers {
			if stored(serverID, pub) {
				appendStored(sec.RemoteSubnets, serverID, pub, peerLabel(sec.Description, pub, serverID))
			}
		}
	}
	for _, r := range ownRoutes {
		if !counted[r.iface+"\x00"+r.orphanComment] {
			out = append(out, r)
		}
	}
	c, ok := confirmed[iface]
	return out, c, ok, nil
}

// PresetsFor — пресеты AllowedIPs клиента. LAN-сети: бриджи из segments,
// пустой segments — все (11.B/11.4); порядок — по адресу, чтобы строка не
// зависела от обхода карты в InterfaceStore. dns — список IP через запятую,
// уже с подставленным умолчанием вызывающего.
func (s *Service) PresetsFor(ctx context.Context, serverNet *net.IPNet, segments []string, dns string) (peersubnet.Presets, error) {
	if s.queries == nil || s.queries.Interfaces == nil {
		return peersubnet.Presets{}, fmt.Errorf("interface store not wired")
	}
	bridges, err := s.lanBridges(ctx)
	if err != nil {
		return peersubnet.Presets{}, fmt.Errorf("список LAN-сегментов не прочитан: %w", err)
	}
	want := map[string]bool{}
	for _, seg := range segments {
		want[seg] = true
	}
	var lan []*net.IPNet
	for _, b := range bridges {
		if len(want) > 0 && !want[b.Name] {
			continue
		}
		if n, err := parseManagedSubnet(b.Address, b.Mask); err == nil {
			lan = append(lan, n)
		}
	}
	sort.Slice(lan, func(i, j int) bool { return bytes.Compare(lan[i].IP, lan[j].IP) < 0 })
	var ips []net.IP
	for _, part := range strings.Split(dns, ",") {
		if ip := net.ParseIP(strings.TrimSpace(part)); ip != nil {
			ips = append(ips, ip)
		}
	}
	return peersubnet.BuildPresets(serverNet, lan, ips), nil
}

// PeerPresets — пресеты для пира managed-сервера id. dns — как введён в форме
// (?dns=); пусто → server.DNS → LAN-адрес роутера — цепочка GenerateConf.
func (s *Service) PeerPresets(ctx context.Context, id, dns string) (peersubnet.Presets, error) {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return peersubnet.Presets{}, fmt.Errorf("сервер %s не найден", id)
	}
	dns, err := ValidatePeerDNS(dns)
	if err != nil {
		return peersubnet.Presets{}, err
	}
	if dns == "" {
		dns = server.DNS
	}
	if dns == "" {
		dns = netif.RouterLANIP(storage.DefaultInterface)
	}
	serverNet, err := parseManagedSubnet(server.Address, server.Mask)
	if err != nil {
		return peersubnet.Presets{}, fmt.Errorf("подсеть сервера: %w", err)
	}
	return s.PresetsFor(ctx, serverNet, server.LANSegments, dns)
}

// LockPeerSubnets — F508: правки сетей за клиентом идут по одной на оба пути
// (системный сервер берёт её через managedSvc). Иначе два параллельных
// сохранения собирают занятые сети до записи друг друга и оба проходят с
// пересекающимися сетями. Держится на всё «занятые → валидация → сверка с
// роутером → запись»; под ней же добавление пира, смена его адреса и подсети
// сервера (F1037). Правки пира, не меняющие ни имени, ни адреса, ни сетей, её
// не берут. Возвращает unlock.
func (s *Service) LockPeerSubnets() (unlock func()) {
	s.peerSubnetsMu.Lock()
	return s.peerSubnetsMu.Unlock
}

// PeerSubnetsLocked — занята ли блокировка LockPeerSubnets прямо сейчас. Только
// для тестов: проба «не взял за N мс» на загруженной машине врёт.
func (s *Service) PeerSubnetsLocked() bool {
	if !s.peerSubnetsMu.TryLock() {
		return true
	}
	s.peerSubnetsMu.Unlock()
	return false
}

// peerRouter — адаптер RCI для peersubnet.Reconcile. Ошибка вместо nil-паники, когда
// Commands не подключены (харнессы без них сети за клиентом не трогают).
func (s *Service) peerRouter() (peersubnet.Router, error) {
	if s.commands == nil || s.commands.Wireguard == nil || s.commands.Routes == nil ||
		s.queries == nil || s.queries.Interfaces == nil {
		return nil, fmt.Errorf("ndms commands not wired")
	}
	return command.NewPeerRouter(s.commands, s.queries), nil
}

// peerPresent — есть ли пир на интерфейсе по свежему rc. Перед allow-ips в
// откатах: на отсутствующий ключ NDMS их принимает, создавая пира.
func (s *Service) peerPresent(ctx context.Context, iface query.Confirmed, pubkey string) (bool, error) {
	wg, err := s.peerCommands(iface)
	if err != nil {
		return false, err
	}
	return wg.PeerPresent(ctx, iface, pubkey)
}

// logRollback — отказ отката Reconcile не должен тонуть: хранилище не тронуто, но
// роутер до следующего сохранения может быть в промежуточном состоянии.
func (s *Service) logRollback(op, subject string, err error) {
	var rb *peersubnet.RollbackError
	if errors.As(err, &rb) {
		s.appLog.Warn(op, subject, "откат сетей за клиентом не завершён: "+rb.Rollback.Error())
	}
}
