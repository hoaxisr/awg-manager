package managed

import (
	"context"
	"fmt"
	"sync"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// peerTraffic — накопленный трафик пиров наших серверов, только в памяти:
// перезапуск демона или перезагрузка роутера начинают итог заново.
//
// Итог = база + живой счётчик роутера. Счётчики обнуляются (выключение пира,
// перезапуск сервера, правки, пересоздающие пира), и это ловится только
// наблюдением: живое меньше увиденного — к базе прибавляется увиденное. Чтение
// без обнуления ничего не прибавляет, поэтому повтор не удваивает итог.
// Учитываются только пиры из записи сервера (observeStored), так что учёт
// ограничен пирами в хранилище; удаление пира или сервера его снимает.
type peerTraffic struct {
	mu sync.Mutex
	// servers — блокировка «живое чтение + наблюдение» по серверу (lockServer).
	// Записи не удаляются: имён серверов единицы и они переиспользуются
	// (Wireguard<N>), а снятие мьютекса, который кто-то ждёт, сломало бы
	// взаимоисключение.
	servers map[string]*sync.Mutex
	base    map[peerKey]counts
	seen    map[peerKey]counts
}

type peerKey struct{ server, pub string }

type counts struct{ rx, tx int64 }

func (t *peerTraffic) initLocked() {
	if t.base == nil {
		t.servers = make(map[string]*sync.Mutex)
		t.base = make(map[peerKey]counts)
		t.seen = make(map[peerKey]counts)
	}
}

// lockServer берёт блокировку сервера и возвращает её снятие. Её держат на
// всём «живое чтение + сверка с записью + наблюдение»: два чтения, легшие в
// учёт в обратном порядке, дали бы ложное обнуление и двойной счёт, а забытый
// пир (forget) ожил бы из чтения, начатого до удаления. Блокировка своя у
// каждого сервера: чтение роутера одного не ждёт другие.
func (t *peerTraffic) lockServer(server string) (unlock func()) {
	t.mu.Lock()
	t.initLocked()
	l := t.servers[server]
	if l == nil {
		l = new(sync.Mutex)
		t.servers[server] = l
	}
	t.mu.Unlock()
	l.Lock()
	return l.Unlock
}

// total — последний наблюдённый итог пира (база + увиденное); false — учёта нет.
func (t *peerTraffic) total(server, pub string) (counts, bool) {
	t.mu.Lock()
	defer t.mu.Unlock()
	k := peerKey{server, pub}
	s, ok := t.seen[k]
	if !ok {
		return counts{}, false
	}
	b := t.base[k]
	return counts{b.rx + s.rx, b.tx + s.tx}, true
}

// observe учитывает живые счётчики пира и возвращает итог.
func (t *peerTraffic) observe(server, pub string, rx, tx int64) (totalRx, totalTx int64) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.initLocked()
	k := peerKey{server, pub}
	b, s := t.base[k], t.seen[k]
	if rx < s.rx {
		b.rx += s.rx
	}
	if tx < s.tx {
		b.tx += s.tx
	}
	t.base[k] = b
	t.seen[k] = counts{rx, tx}
	return b.rx + rx, b.tx + tx
}

// reset обнуляет итог при живых счётчиках rx/tx.
func (t *peerTraffic) reset(server, pub string, rx, tx int64) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.initLocked()
	k := peerKey{server, pub}
	t.base[k] = counts{-rx, -tx}
	t.seen[k] = counts{rx, tx}
}

// forget и forgetServer берут блокировку сервера: наблюдение, начатое до
// удаления записи, закончится раньше, а следующее сверится с записью.
func (t *peerTraffic) forget(server, pub string) {
	defer t.lockServer(server)()
	t.mu.Lock()
	defer t.mu.Unlock()
	k := peerKey{server, pub}
	delete(t.base, k)
	delete(t.seen, k)
}

func (t *peerTraffic) forgetServer(server string) {
	defer t.lockServer(server)()
	t.mu.Lock()
	defer t.mu.Unlock()
	for k := range t.base {
		if k.server == server {
			delete(t.base, k)
			delete(t.seen, k)
		}
	}
}

// readLivePeers — свежие счётчики пиров интерфейса: кэш Peers сброшен, чтобы
// не взять значения до прошлой операции. Вызывать под lockServer.
func (s *Service) readLivePeers(ctx context.Context, iface string) ([]ndms.Peer, error) {
	if s.queries == nil || s.queries.Peers == nil {
		return nil, fmt.Errorf("peer store not wired")
	}
	s.queries.Peers.Invalidate(iface)
	return s.queries.Peers.GetPeers(ctx, iface)
}

// observeLive — свежее наблюдение пиров сервера перед операцией, которая может
// обнулить счётчики. Сбой чтения — молча: учёт не меняется, операция идёт.
func (s *Service) observeLive(ctx context.Context, server *storage.ManagedServer) {
	defer s.traffic.lockServer(server.InterfaceName)()
	live, err := s.readLivePeers(ctx, server.InterfaceName)
	if err != nil {
		return
	}
	s.observeStored(server.InterfaceName, live)
}

// observeStored наблюдает пиров живого ответа, которые есть в записи сервера,
// и возвращает их итоги по ключу. Запись читается здесь, под lockServer:
// пир, удалённый из хранилища (его учёт снят forget), не заводится заново из
// ещё тёплого кэша Peers. id сервера = имя интерфейса.
func (s *Service) observeStored(id string, live []ndms.Peer) map[string]counts {
	totals := map[string]counts{}
	stored, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return totals
	}
	for _, p := range live {
		if s.findPeerIndex(stored, p.PublicKey) < 0 {
			continue
		}
		rx, tx := s.traffic.observe(id, p.PublicKey, p.RxBytes, p.TxBytes)
		totals[p.PublicKey] = counts{rx, tx}
	}
	return totals
}

// liveTotals — живые пиры сервера (кэш Peers, без сброса) и итоги пиров из
// записи; ok=false — чтение не удалось, учёт не тронут.
//
// Кэш Peers при неудачной выборке после TTL отдаёт прежнее значение с
// err == nil (KeyedStore.Get). Наблюдать его безопасно: кэш монотонен
// (singleflight, значение не старше увиденного), и observe его не сочтёт
// обнулением.
func (s *Service) liveTotals(ctx context.Context, id string) ([]ndms.Peer, map[string]counts, bool) {
	defer s.traffic.lockServer(id)()
	live, err := s.queries.Peers.GetPeers(ctx, id)
	if err != nil {
		return nil, nil, false
	}
	return live, s.observeStored(id, live), true
}

// ResetPeerTraffic обнуляет накопленный итог пира: база = −живое.
func (s *Service) ResetPeerTraffic(ctx context.Context, id, pubkey string) error {
	// Проверка записи — под блокировкой сервера: сброс пира, удаляемого
	// параллельно, не заведёт его учёт после forget.
	defer s.traffic.lockServer(id)()
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}
	if s.findPeerIndex(server, pubkey) < 0 {
		return fmt.Errorf("клиент %s не найден", shortKey(pubkey))
	}
	live, err := s.readLivePeers(ctx, server.InterfaceName)
	if err != nil {
		return fmt.Errorf("счётчики клиента не прочитаны: %w", err)
	}
	// Пира нет на роутере — живых счётчиков нет, база с нуля.
	var rx, tx int64
	for _, p := range live {
		if p.PublicKey == pubkey {
			rx, tx = p.RxBytes, p.TxBytes
			break
		}
	}
	s.traffic.reset(server.InterfaceName, pubkey, rx, tx)
	return nil
}
