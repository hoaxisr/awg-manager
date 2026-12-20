package managed

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func wantTotal(t *testing.T, gotRx, gotTx, rx, tx int64) {
	t.Helper()
	if gotRx != rx || gotTx != tx {
		t.Fatalf("итог = (%d,%d), ждали (%d,%d)", gotRx, gotTx, rx, tx)
	}
}

func TestPeerTraffic_GrowsWithLive(t *testing.T) {
	var tr peerTraffic
	rx, tx := tr.observe("Wireguard0", "PK", 10, 5)
	wantTotal(t, rx, tx, 10, 5)
	rx, tx = tr.observe("Wireguard0", "PK", 30, 8)
	wantTotal(t, rx, tx, 30, 8)
}

func TestPeerTraffic_ResetDetected(t *testing.T) {
	var tr peerTraffic
	tr.observe("Wireguard0", "PK", 30, 8)
	rx, tx := tr.observe("Wireguard0", "PK", 2, 1)
	wantTotal(t, rx, tx, 32, 9)
	rx, tx = tr.observe("Wireguard0", "PK", 4, 1)
	wantTotal(t, rx, tx, 34, 9)
}

// Операция счётчик не обнулила (или упала) — повторное наблюдение того же
// значения не удваивает итог.
func TestPeerTraffic_NoDoubleCountWithoutReset(t *testing.T) {
	var tr peerTraffic
	tr.observe("Wireguard0", "PK", 30, 8)
	rx, tx := tr.observe("Wireguard0", "PK", 30, 8)
	wantTotal(t, rx, tx, 30, 8)
	rx, tx = tr.observe("Wireguard0", "PK", 31, 8)
	wantTotal(t, rx, tx, 31, 8)
}

func TestPeerTraffic_PerDirection(t *testing.T) {
	var tr peerTraffic
	tr.observe("Wireguard0", "PK", 30, 8)
	rx, tx := tr.observe("Wireguard0", "PK", 31, 2)
	wantTotal(t, rx, tx, 31, 10)
}

func TestPeerTraffic_ResetToZero(t *testing.T) {
	var tr peerTraffic
	tr.observe("Wireguard0", "PK", 30, 8)
	tr.reset("Wireguard0", "PK", 30, 8)
	rx, tx := tr.observe("Wireguard0", "PK", 30, 8)
	wantTotal(t, rx, tx, 0, 0)
	rx, tx = tr.observe("Wireguard0", "PK", 35, 10)
	wantTotal(t, rx, tx, 5, 2)
}

func TestPeerTraffic_ResetThenCounterReset(t *testing.T) {
	var tr peerTraffic
	tr.observe("Wireguard0", "PK", 30, 8)
	tr.reset("Wireguard0", "PK", 30, 8)
	rx, tx := tr.observe("Wireguard0", "PK", 3, 1)
	wantTotal(t, rx, tx, 3, 1)
}

func TestPeerTraffic_Forget(t *testing.T) {
	var tr peerTraffic
	tr.observe("Wireguard0", "PK", 30, 8)
	tr.observe("Wireguard0", "PK", 2, 1) // база 30/8
	tr.observe("Wireguard0", "OTHER", 30, 8)
	tr.observe("Wireguard0", "OTHER", 2, 1)
	tr.forget("Wireguard0", "PK")
	rx, tx := tr.observe("Wireguard0", "PK", 1, 1)
	wantTotal(t, rx, tx, 1, 1)
	rx, tx = tr.observe("Wireguard0", "OTHER", 3, 1)
	wantTotal(t, rx, tx, 33, 9)
}

func TestPeerTraffic_ForgetServer(t *testing.T) {
	var tr peerTraffic
	for _, srv := range []string{"Wireguard0", "Wireguard1"} {
		tr.observe(srv, "PK", 30, 8)
		tr.observe(srv, "PK", 2, 1)
	}
	tr.forgetServer("Wireguard0")
	rx, tx := tr.observe("Wireguard0", "PK", 1, 1)
	wantTotal(t, rx, tx, 1, 1)
	rx, tx = tr.observe("Wireguard1", "PK", 3, 1)
	wantTotal(t, rx, tx, 33, 9)
}

// trafficRig — сервис на фейковом роутере, чьи счётчики пиров тест меняет
// между вызовами. Кэш Peers (TTL 8 с) тест сам не сбрасывает: только
// expire — как истечение TTL.
type trafficRig struct {
	t     *testing.T
	state string
	fg    *query.FakeGetter
	q     *query.Queries
	svc   *Service
}

const trafficPK = "katcNyLsEKRC9nxxyRLjD+Hh12bu57JjUECc9U37WzM="

func newTrafficRig(t *testing.T, state string) *trafficRig {
	t.Helper()
	store := storage.NewSettingsStore(t.TempDir())
	if _, err := store.Load(); err != nil {
		t.Fatal(err)
	}
	if err := store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Peers:         []storage.ManagedPeer{{PublicKey: trafficPK, Description: "dacha", Enabled: true}},
	}); err != nil {
		t.Fatal(err)
	}
	fg := query.NewFakeGetter()
	fg.SetRC("Wireguard0", `{"wireguard":{"peer":[{"key":"`+trafficPK+`"}]}}`)
	q := query.NewQueries(query.Deps{Getter: fg, Logger: query.NopLogger()})
	poster := &fakePoster{}
	svc := New(poster, nil, q, nil, store, slog.New(slog.NewTextHandler(io.Discard, nil)), nil)
	svc.commands = command.NewCommands(command.Deps{Poster: poster, Save: command.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil), Queries: q})
	return &trafficRig{t: t, state: state, fg: fg, q: q, svc: svc}
}

// setLive — роутер теперь отдаёт эти счётчики пиров (pk:rx,tx).
func (r *trafficRig) setLive(peers ...ndms.Peer) {
	r.t.Helper()
	var b strings.Builder
	for i, p := range peers {
		if i > 0 {
			b.WriteString(",")
		}
		fmt.Fprintf(&b, `{"public-key":%q,"rxbytes":%d,"txbytes":%d,"enabled":true}`, p.PublicKey, p.RxBytes, p.TxBytes)
	}
	r.fg.SetError("/show/interface/", nil)
	r.fg.SetJSON("/show/interface/", `{"Wireguard0":{"id":"Wireguard0","type":"Wireguard","state":"`+r.state+`","wireguard":{"peer":[`+b.String()+`]}}}`)
	r.q.Interfaces.Invalidate("Wireguard0")
}

func (r *trafficRig) expire() { r.q.Peers.Invalidate("Wireguard0") }

func (r *trafficRig) stats() ManagedPeerStats {
	r.t.Helper()
	st, err := r.svc.GetStats(context.Background(), "Wireguard0")
	if err != nil {
		r.t.Fatalf("GetStats: %v", err)
	}
	for _, p := range st.Peers {
		if p.PublicKey == trafficPK {
			return p
		}
	}
	r.t.Fatalf("пира нет в статистике: %+v", st.Peers)
	return ManagedPeerStats{}
}

func peer(pk string, rx, tx int64) ndms.Peer {
	return ndms.Peer{PublicKey: pk, RxBytes: rx, TxBytes: tx}
}

func (r *trafficRig) seen(pk string) (counts, bool) {
	r.svc.traffic.mu.Lock()
	defer r.svc.traffic.mu.Unlock()
	c, ok := r.svc.traffic.seen[peerKey{"Wireguard0", pk}]
	return c, ok
}

func (r *trafficRig) base(pk string) counts {
	r.svc.traffic.mu.Lock()
	defer r.svc.traffic.mu.Unlock()
	return r.svc.traffic.base[peerKey{"Wireguard0", pk}]
}

// Пир есть только в кэше списка (WGServers, 30 с): его цифры — не живые, в
// учёт они не идут; живой пир учитывается.
func TestGetStats_ObservesOnlyLivePeers(t *testing.T) {
	const other = "OTHERNyLsEKRC9nxxyRLjD+Hh12bu57JjUECc9U37WzM="
	r := newTrafficRig(t, "down")
	r.setLive(peer(trafficPK, 10, 5), peer(other, 40, 4))
	// Кэш списка: оба пира; учёт этим чтением не тронут.
	if _, err := r.q.WGServers.Get(context.Background(), "Wireguard0"); err != nil {
		t.Fatal(err)
	}
	r.setLive(peer(trafficPK, 12, 6))
	r.expire()

	st, err := r.svc.GetStats(context.Background(), "Wireguard0")
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]ManagedPeerStats{}
	for _, p := range st.Peers {
		got[p.PublicKey] = p
	}
	if p := got[trafficPK]; p.RxBytes != 12 || p.TxBytes != 6 {
		t.Fatalf("живой пир = %+v", p)
	}
	// Пир из кэша списка отдаётся как сейчас — цифрами кэша.
	if p := got[other]; p.RxBytes != 40 || p.TxBytes != 4 {
		t.Fatalf("пир из кэша списка = %+v", p)
	}
	if c, ok := r.seen(trafficPK); !ok || c != (counts{12, 6}) {
		t.Fatalf("живой пир не учтён: %+v %v", c, ok)
	}
	if c, ok := r.seen(other); ok {
		t.Fatalf("пир из кэша списка попал в учёт: %+v", c)
	}
}

// GetPeers упал — учёт не меняется (иначе старые цифры кэша сочлись бы
// обнулением и итог удвоился), а отдаётся последний наблюдённый итог, не сырые
// цифры кэша списка.
func TestGetStats_StaleFallbackDoesNotObserve(t *testing.T) {
	r := newTrafficRig(t, "down")
	r.setLive(peer(trafficPK, 10, 5))
	r.stats() // кэш списка: 10/5
	r.setLive(peer(trafficPK, 30, 8))
	r.expire()
	r.stats() // учтено 30/8

	r.fg.SetError("/show/interface/", errors.New("rci down"))
	r.q.Interfaces.Invalidate("Wireguard0")
	r.expire()
	if got := r.stats(); got.RxBytes != 30 || got.TxBytes != 8 {
		t.Fatalf("ждали последний итог 30/8, а не %+v", got)
	}
	if c, _ := r.seen(trafficPK); c != (counts{30, 8}) {
		t.Fatalf("увиденное изменилось: %+v", c)
	}
	if b := r.base(trafficPK); b != (counts{}) {
		t.Fatalf("база изменилась: %+v", b)
	}
}

// Перед операцией, обнуляющей счётчики, — свежее чтение: трафик с прошлого
// наблюдения не теряется, а после обнуления итог прежний.
func TestTogglePeer_ObservesFreshBeforeOperation(t *testing.T) {
	ops := map[string]func(*Service) error{
		"peer off":   func(s *Service) error { return s.TogglePeer(context.Background(), "Wireguard0", trafficPK, false) },
		"peer on":    func(s *Service) error { return s.TogglePeer(context.Background(), "Wireguard0", trafficPK, true) },
		"server off": func(s *Service) error { return s.SetEnabled(context.Background(), "Wireguard0", false) },
		"server on":  func(s *Service) error { return s.SetEnabled(context.Background(), "Wireguard0", true) },
		"restart":    func(s *Service) error { return s.RestartOrStart(context.Background(), "Wireguard0") },
	}
	for name, op := range ops {
		t.Run(name, func(t *testing.T) {
			r := newTrafficRig(t, "down") // down: RestartOrStart без паузы 1.2 с
			r.setLive(peer(trafficPK, 10, 5))
			r.stats()                         // учтено 10/5, кэш Peers тёплый
			r.setLive(peer(trafficPK, 30, 8)) // трафик шёл, кэш Peers ещё 10/5
			if err := op(r.svc); err != nil {
				t.Fatalf("операция: %v", err)
			}
			r.setLive(peer(trafficPK, 0, 0)) // операция обнулила счётчики
			r.expire()
			if got := r.stats(); got.RxBytes != 30 || got.TxBytes != 8 {
				t.Fatalf("итог после обнуления = %d/%d, ждали 30/8", got.RxBytes, got.TxBytes)
			}
		})
	}
}

func TestDeletePeer_ForgetsTraffic(t *testing.T) {
	s := newServiceWithOracle(t, query.NewFakeNDMS(), nil, storage.ManagedServer{
		InterfaceName: "Wireguard3",
		Peers:         []storage.ManagedPeer{{PublicKey: "K"}, {PublicKey: "L"}},
	})
	s.traffic.observe("Wireguard3", "K", 30, 8)
	s.traffic.observe("Wireguard3", "L", 30, 8)
	if err := s.DeletePeer(context.Background(), "Wireguard3", "K"); err != nil {
		t.Fatal(err)
	}
	if _, ok := s.traffic.seen[peerKey{"Wireguard3", "K"}]; ok {
		t.Fatal("учёт удалённого пира остался")
	}
	if _, ok := s.traffic.seen[peerKey{"Wireguard3", "L"}]; !ok {
		t.Fatal("учёт соседнего пира снят")
	}
}

func TestDelete_ForgetsServerTraffic(t *testing.T) {
	s := newServiceWithOracle(t, query.NewFakeNDMS(), nil,
		storage.ManagedServer{InterfaceName: "Wireguard3"},
		storage.ManagedServer{InterfaceName: "Wireguard4"})
	s.traffic.observe("Wireguard3", "K", 30, 8)
	s.traffic.observe("Wireguard4", "K", 30, 8)
	if err := s.Delete(context.Background(), "Wireguard3"); err != nil {
		t.Fatal(err)
	}
	if _, ok := s.traffic.seen[peerKey{"Wireguard3", "K"}]; ok {
		t.Fatal("учёт удалённого сервера остался")
	}
	if _, ok := s.traffic.seen[peerKey{"Wireguard4", "K"}]; !ok {
		t.Fatal("учёт другого сервера снят")
	}
}

func TestResetPeerTraffic_ZeroesTotal(t *testing.T) {
	r := newTrafficRig(t, "down")
	r.setLive(peer(trafficPK, 10, 5))
	r.stats()
	r.setLive(peer(trafficPK, 0, 0)) // обнуление: база 10/5
	r.expire()
	r.stats()
	r.setLive(peer(trafficPK, 20, 6)) // итог 30/11, кэш Peers ещё 0/0
	if err := r.svc.ResetPeerTraffic(context.Background(), "Wireguard0", trafficPK); err != nil {
		t.Fatal(err)
	}
	if got := r.stats(); got.RxBytes != 0 || got.TxBytes != 0 {
		t.Fatalf("после сброса %d/%d, ждали 0/0", got.RxBytes, got.TxBytes)
	}
	r.setLive(peer(trafficPK, 25, 9))
	r.expire()
	if got := r.stats(); got.RxBytes != 5 || got.TxBytes != 3 {
		t.Fatalf("после сброса и трафика %d/%d, ждали 5/3", got.RxBytes, got.TxBytes)
	}
	if err := r.svc.ResetPeerTraffic(context.Background(), "Wireguard0", "nope"); err == nil {
		t.Fatal("сброс неизвестного пира без ошибки")
	}
}

// Сброс, затем сбой чтения: отдаётся 0/0, а не полный счётчик роутера из
// кэша списка — иначе сбой RCI на виду отменил бы сброс.
func TestGetStats_ResetThenReadFailureKeepsZero(t *testing.T) {
	r := newTrafficRig(t, "down")
	r.setLive(peer(trafficPK, 30, 8))
	r.stats() // кэш списка: 30/8
	if err := r.svc.ResetPeerTraffic(context.Background(), "Wireguard0", trafficPK); err != nil {
		t.Fatal(err)
	}
	r.fg.SetError("/show/interface/", errors.New("rci down"))
	r.q.Interfaces.Invalidate("Wireguard0")
	r.expire()
	if got := r.stats(); got.RxBytes != 0 || got.TxBytes != 0 {
		t.Fatalf("после сброса и сбоя чтения %d/%d, ждали 0/0", got.RxBytes, got.TxBytes)
	}
}

// Тёплый кэш Peers ещё держит удалённого пира: снимок в ответе DeletePeer
// (GetStats) не заводит его учёт заново, и пир, добавленный снова с тем же
// ключом, начинает итог с нуля.
func TestDeletePeer_WarmPeersCacheDoesNotRevive(t *testing.T) {
	r := newTrafficRig(t, "down")
	r.setLive(peer(trafficPK, 30, 8))
	r.stats()                               // учтено 30/8, кэш Peers тёплый
	r.fg.SetJSON("/show/rc/ip/route", `[]`) // своих маршрутов у пира нет
	if err := r.svc.DeletePeer(context.Background(), "Wireguard0", trafficPK); err != nil {
		t.Fatalf("DeletePeer: %v", err)
	}
	if _, err := r.svc.GetStats(context.Background(), "Wireguard0"); err != nil {
		t.Fatal(err)
	}
	if c, ok := r.seen(trafficPK); ok {
		t.Fatalf("учёт удалённого пира ожил: %+v", c)
	}

	if err := r.svc.settings.UpdateManagedServer("Wireguard0", func(sv *storage.ManagedServer) error {
		sv.Peers = append(sv.Peers, storage.ManagedPeer{PublicKey: trafficPK, Enabled: true})
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	r.setLive(peer(trafficPK, 2, 1))
	r.expire()
	if got := r.stats(); got.RxBytes != 2 || got.TxBytes != 1 {
		t.Fatalf("пир с тем же ключом: итог %d/%d, ждали 2/1", got.RxBytes, got.TxBytes)
	}
}

// TogglePeer наблюдает трафик до LockPeerSubnets: блокировку сервера может
// держать GetStats на всё чтение роутера, и правки сетей ждали бы его. Здесь
// сети заняты — наблюдение всё равно проходит, операция ждёт только сетей.
func TestTogglePeer_ObservesOutsidePeerSubnetsLock(t *testing.T) {
	r := newTrafficRig(t, "up")
	r.setLive(peer(trafficPK, 10, 5))
	unlock := r.svc.LockPeerSubnets()
	done := make(chan error, 1)
	go func() { done <- r.svc.TogglePeer(context.Background(), "Wireguard0", trafficPK, false) }()

	deadline := time.Now().Add(10 * time.Second)
	for {
		if _, ok := r.seen(trafficPK); ok {
			break
		}
		if time.Now().After(deadline) {
			unlock()
			<-done
			t.Fatal("наблюдение ждёт LockPeerSubnets")
		}
		time.Sleep(time.Millisecond)
	}
	unlock()
	if err := <-done; err != nil {
		t.Fatalf("TogglePeer: %v", err)
	}
}
