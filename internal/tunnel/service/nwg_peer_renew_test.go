package service

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/tunnel/config"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
)

// F1079: правки, меняющие сервер, ставят пира заново — на всех трёх путях.

func renewTunnel() (old, upd *storage.AWGTunnel) {
	old = &storage.AWGTunnel{ID: "awg20", Name: "nwg", Backend: "nativewg",
		Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420,
			AWGObfuscation: storage.AWGObfuscation{Jc: 4, Jmin: 40, Jmax: 70, H1: "1", H2: "2", H3: "3", H4: "4"}},
		Peer: storage.AWGPeer{PublicKey: "pk", Endpoint: "198.51.100.1:51820", AllowedIPs: []string{"0.0.0.0/0"}}}
	cp := *old
	cp.Peer.Endpoint = "198.51.100.2:51820"
	return old, &cp
}

// Маскировка уходит раньше пира: поставленный заново, он сразу начинает
// рукопожатие, и со старой новый сервер его не принял бы.
func TestApplyDiffNWG_EndpointAndASC_ASCFirst(t *testing.T) {
	ndmsinfo.Reset()
	t.Cleanup(ndmsinfo.Reset)
	fg := query.NewFakeGetter()
	fg.SetJSON("/show/version", `{"release":"5.01.C.6.0-0","title":"5.1.6"}`)
	if err := ndmsinfo.Init(context.Background(), query.NewSystemInfoStore(fg, nil), 10*time.Second); err != nil {
		t.Fatal(err)
	}
	// Маскировка идёт командным постером, пир — батчем транспорта: общий журнал.
	var mu sync.Mutex
	var sent []string
	add := func(body string) {
		mu.Lock()
		sent = append(sent, body)
		mu.Unlock()
	}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		add(string(b))
		_, _ = w.Write([]byte(`[{}]`))
	}))
	t.Cleanup(srv.Close)
	f := query.NewFakeNDMS(ndms.Interface{ID: "Wireguard0", Type: "Wireguard"})
	q := query.NewQueries(query.Deps{Getter: f, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	sc := command.NewSaveCoordinator(f, nopPublisher{}, time.Hour, time.Hour, 0, nil)
	sc.SetSaveTimings(command.SaveEventCap, 0, command.SaveAfterRemoval)
	cmds := command.NewCommands(command.Deps{Poster: loggedPoster{f, add}, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	old, upd := renewTunnel()
	upd.Interface.Jc = 9
	if _, err := s.applyDiffNWG(context.Background(), old, upd); err != nil {
		t.Fatal(err)
	}
	mu.Lock()
	defer mu.Unlock()
	if len(sent) < 2 || !strings.Contains(sent[0], `"asc"`) || !strings.Contains(sent[1], `{"key":"pk","no":true}`) {
		t.Fatalf("порядок: %v", sent)
	}
}

type loggedPoster struct {
	*query.FakeNDMS
	add func(string)
}

func (p loggedPoster) Post(ctx context.Context, payload any) (json.RawMessage, error) {
	b, _ := json.Marshal(payload)
	p.add(string(b))
	return p.FakeNDMS.Post(ctx, payload)
}

// Слот не собрался — прежний пир не тронут, и второй раз новый слот не собирают:
// вторая сборка — возврат прежнего.
func TestApplyDiffNWG_EndpointChanged_SlotOnce(t *testing.T) {
	op, _, bodies := nwgOnOracle(t)
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	op.TrackKmodSlotForTest("awg20")
	old, upd := renewTunnel()
	_, err := s.applyDiffNWG(context.Background(), old, upd)
	if err == nil || strings.Count(err.Error(), "kmod add:") != 2 || strings.Contains(err.Error(), "без пира") {
		t.Fatalf("сборка слота должна быть одна и одна в возврате: %v", err)
	}
	if len(bodies()) != 0 {
		t.Fatalf("прежний пир тронут: %v", bodies())
	}
}

// Пира на роутере нет, поставить его не вышло — endpoint слота не уходит: по
// отсутствующему ключу он создал бы пустого пира. Сервер при этом прежний.
func TestApplyDiffNWG_PeerFailed_NoSlotAfter(t *testing.T) {
	op, f, _ := nwgOnOracle(t)
	f.SetDetail("Wireguard0", json.RawMessage(`{"wireguard":{"status":"up","peer":[]}}`))
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	op.TrackKmodSlotForTest("awg20")
	old, _ := renewTunnel()
	upd := *old
	upd.Peer.PersistentKeepalive = "30"
	upd.Interface.Jc = 9
	_, err := s.applyDiffNWG(context.Background(), old, &upd)
	// Одна сборка — от самого пира, вторая — от возврата прежнего.
	if err == nil || strings.Count(err.Error(), "kmod add:") != 2 {
		t.Fatalf("после отказа пира слот не собирают: %v", err)
	}
}

func TestSyncKeyAndPeer_EndpointChanged_RenewsPeer(t *testing.T) {
	op, _, bodies := nwgOnOracle(t)
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}
	old, upd := renewTunnel()
	if err := s.syncKeyAndPeer(context.Background(), old, upd); err != nil {
		t.Fatal(err)
	}
	if !anyContains(bodies(), `{"key":"pk","no":true}`) {
		t.Fatalf("пир не снят: %v", bodies())
	}
}

func TestReplaceConfigNWG_SameKeyNewServer_RenewsPeer(t *testing.T) {
	op, _, bodies := nwgOnOracle(t)
	s, _ := serviceWithStore(t)
	s.nwgOperator = op
	parsed, err := config.Parse(sampleConf)
	if err != nil {
		t.Fatal(err)
	}
	old, _ := renewTunnel()
	old.Peer.PublicKey = parsed.Peer.PublicKey
	if err := s.store.Create(old); err != nil {
		t.Fatal(err)
	}
	if err := s.ReplaceConfig(context.Background(), "awg20", sampleConf, ""); err != nil {
		t.Fatal(err)
	}
	if !anyContains(bodies(), `{"key":"`+parsed.Peer.PublicKey+`","no":true}`) {
		t.Fatalf("пир не снят: %v", bodies())
	}
}
