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
//
// ponytail: записи пиров, которых нет в хранилище (сняты мимо панели), не
// чистятся — память ограничена числом пиров на роутере и сбрасывается
// перезапуском демона.
type peerTraffic struct {
	// live держит вызывающий на всё «живое чтение + наблюдение»: два чтения,
	// легшие в учёт в обратном порядке, дали бы ложное обнуление и двойной счёт.
	live sync.Mutex

	mu   sync.Mutex
	base map[peerKey]counts
	seen map[peerKey]counts
}

type peerKey struct{ server, pub string }

type counts struct{ rx, tx int64 }

func (t *peerTraffic) initLocked() {
	if t.base == nil {
		t.base = make(map[peerKey]counts)
		t.seen = make(map[peerKey]counts)
	}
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

func (t *peerTraffic) forget(server, pub string) {
	t.mu.Lock()
	defer t.mu.Unlock()
	k := peerKey{server, pub}
	delete(t.base, k)
	delete(t.seen, k)
}

func (t *peerTraffic) forgetServer(server string) {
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
// не взять значения до прошлой операции. Вызывать под traffic.live.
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
	s.traffic.live.Lock()
	defer s.traffic.live.Unlock()
	live, err := s.readLivePeers(ctx, server.InterfaceName)
	if err != nil {
		return
	}
	for _, p := range live {
		s.traffic.observe(server.InterfaceName, p.PublicKey, p.RxBytes, p.TxBytes)
	}
}

// ResetPeerTraffic обнуляет накопленный итог пира: база = −живое.
func (s *Service) ResetPeerTraffic(ctx context.Context, id, pubkey string) error {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("managed server not found: %s", id)
	}
	if s.findPeerIndex(server, pubkey) < 0 {
		return fmt.Errorf("peer not found: %s", pubkey)
	}
	s.traffic.live.Lock()
	defer s.traffic.live.Unlock()
	live, err := s.readLivePeers(ctx, server.InterfaceName)
	if err != nil {
		return fmt.Errorf("read peer counters: %w", err)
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
