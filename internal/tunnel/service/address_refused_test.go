package service

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
)

// addrRefusingNDMS отвечает на адрес refuse отказом прошивки, но, как и она,
// адрес принимает: возвращать прежний обязан вызывающий.
type addrRefusingNDMS struct {
	*query.FakeNDMS
	refuse string
}

func (p *addrRefusingNDMS) Post(ctx context.Context, payload any) (json.RawMessage, error) {
	raw, err := p.FakeNDMS.Post(ctx, payload)
	if b, _ := json.Marshal(payload); err == nil && strings.Contains(string(b), `"address":"`+p.refuse+`"`) {
		return json.RawMessage(`{"interface":{"Wireguard0":{"ip":{"address":{"status":[{"status":"error","message":"\"Wireguard0\": network ` +
			p.refuse + `/32 conflicts with interface \"Wireguard2\"."}]}}}}}`), nil
	}
	return raw, err
}

// Правка работающего туннеля на занятый адрес (F1046) отказывает целиком:
// причина названа, прежний адрес возвращён, ключ и имя на роутер не ушли —
// запись handler тоже не сменит. Мутации: без возврата адреса, ключ до
// адреса, переименование до правки — красный.
func TestUpdateNWG_AddressInUse_RouterUnchanged(t *testing.T) {
	f := &addrRefusingNDMS{refuse: "10.2.0.2", FakeNDMS: query.NewFakeNDMS(
		ndms.Interface{ID: "Wireguard0", Type: "Wireguard", Description: "nwg"},
		ndms.Interface{ID: "Wireguard2", Type: "Wireguard", Description: "Proton"})}
	f.SetDetail("Wireguard0", json.RawMessage(`{"link":"up","summary":{"layer":{"conf":"running"}},
		"wireguard":{"status":"up","peer":[{"online":true,"last-handshake":5}]}}`))
	q := query.NewQueries(query.Deps{Getter: f, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
	sc := command.NewSaveCoordinator(f, nopPublisher{}, time.Hour, time.Hour, 0, nil)
	sc.SetSaveTimings(command.SaveEventCap, 0, command.SaveAfterRemoval)
	cmds := command.NewCommands(command.Deps{Poster: f, Save: sc, Queries: q, IsOS5: func() bool { return true }})
	var batches strings.Builder // ключ уходит батчем мимо Poster
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.Copy(&batches, r.Body)
		_, _ = w.Write([]byte(`[{}]`))
	}))
	t.Cleanup(srv.Close)
	tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
	op := nwg.NewOperator(q, cmds, tr, nil)
	t.Cleanup(func() { op.Close(); tr.Close() })
	s := &ServiceImpl{state: NewMockStateManager(), nwgOperator: op}

	old := &storage.AWGTunnel{ID: "awg20", Name: "nwg", Backend: "nativewg", Enabled: true,
		Interface: storage.AWGInterface{PrivateKey: "OLDPRIV", Address: "10.0.0.1/32", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "peerkey", Endpoint: "192.0.2.7:51820"}}
	upd := *old
	upd.Name = "renamed"
	upd.Interface.PrivateKey = "NEWPRIV"
	upd.Interface.Address = "10.2.0.2/32"

	err := s.Update(context.Background(), old, &upd)
	if !errors.Is(err, tunnel.ErrAddressInUse) || !strings.HasPrefix(err.Error(), "адрес 10.2.0.2/32 пересекается с включённым интерфейсом «Proton» (Wireguard2)") {
		t.Fatalf("err = %v, ждали отказ с держателем адреса", err)
	}
	all := strings.Join(f.Posts, "\n")
	if strings.LastIndex(all, `"10.0.0.1"`) < strings.LastIndex(all, `"10.2.0.2"`) {
		t.Fatalf("прежний адрес не возвращён: %s", all)
	}
	if strings.Contains(batches.String(), "NEWPRIV") || strings.Contains(all, "renamed") {
		t.Fatalf("отказанная правка частично ушла на роутер: %s%s", all, batches.String())
	}

	// Свободный адрес: та же правка проходит целиком.
	upd.Interface.Address = "10.0.0.3/32"
	if err := s.Update(context.Background(), old, &upd); err != nil {
		t.Fatal(err)
	}
	all = strings.Join(f.Posts, "\n")
	if !strings.Contains(batches.String(), "NEWPRIV") || !strings.Contains(all, "renamed") {
		t.Fatalf("правка не дошла до роутера: %s", all)
	}
}
