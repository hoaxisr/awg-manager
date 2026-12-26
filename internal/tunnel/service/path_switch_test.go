package service

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// Правка меняет путь туннеля (ASC → awg_proxy), и запуск по новому пути
// отказывает: туннель возвращается на прежнюю запись вместе с прежним ключом.
// Не поднялся и он (адрес занят, F1046) — оркестратор об этом знает, и
// следующее «Запустить» действительно запускает. Мутации: без возврата
// ключа, без повторного Start, без NoteStopped — красный.
func TestUpdateNWG_PathSwitchStartRefused_Restores(t *testing.T) {
	ndmsinfo.Reset()
	t.Cleanup(ndmsinfo.Reset)
	fg := query.NewFakeGetter()
	fg.SetJSON("/show/version", `{"release":"5.01.C.6.0-0","title":"5.1.6"}`)
	if err := ndmsinfo.Init(context.Background(), query.NewSystemInfoStore(fg, nil), 10*time.Second); err != nil {
		t.Fatal(err)
	}
	if !ndmsinfo.SupportsWireguardASC() || ndmsinfo.SupportsWireguardASC3() {
		t.Fatal("нужна прошивка с ASC 2.0 без 3.x")
	}

	for _, refuse := range []bool{false, true} {
		t.Run(map[bool]string{false: "прежний поднят", true: "прежний не поднят"}[refuse], func(t *testing.T) {
			var refused atomic.Bool
			refused.Store(refuse)
			var mu sync.Mutex
			var bodies []string
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				b, _ := io.ReadAll(r.Body)
				mu.Lock()
				bodies = append(bodies, string(b))
				mu.Unlock()
				var cmds []json.RawMessage
				_ = json.Unmarshal(b, &cmds)
				out := make([]string, len(cmds))
				for i, c := range cmds {
					out[i] = "{}"
					if refused.Load() && strings.Contains(string(c), `"up":true`) {
						out[i] = `{"interface":{"up":{"status":[{"status":"error","message":"\"Wireguard0\": network 10.0.0.1/32 conflicts with interface \"Wireguard2\"."}]}}}`
					}
				}
				_, _ = w.Write([]byte("[" + strings.Join(out, ",") + "]"))
			}))
			t.Cleanup(srv.Close)
			ups := func() (n int) {
				mu.Lock()
				defer mu.Unlock()
				for _, b := range bodies {
					n += strings.Count(b, `"up":true`)
				}
				return n
			}
			f := query.NewFakeNDMS(ndms.Interface{ID: "Wireguard0", Type: "Wireguard"})
			f.SetDetail("Wireguard0", json.RawMessage(`{"link":"up","summary":{"layer":{"conf":"running"}},
				"wireguard":{"status":"up","peer":[{"online":true,"last-handshake":5}]}}`))
			q := query.NewQueries(query.Deps{Getter: f, Logger: query.NopLogger(), IsOS5: func() bool { return true }})
			sc := command.NewSaveCoordinator(f, nopPublisher{}, time.Hour, time.Hour, 0, nil)
			sc.SetSaveTimings(command.SaveEventCap, 0, command.SaveAfterRemoval)
			cmds := command.NewCommands(command.Deps{Poster: f, Save: sc, Queries: q, IsOS5: func() bool { return true }})
			tr := transport.NewWithURL(srv.URL, transport.NewSemaphore(2))
			op := nwg.NewOperator(q, cmds, tr, nil)
			t.Cleanup(func() { op.Close(); tr.Close() })

			dir := t.TempDir()
			store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
			old := &storage.AWGTunnel{ID: "awg20", Name: "nwg", Backend: "nativewg", Enabled: true,
				Interface: storage.AWGInterface{PrivateKey: "OLDPRIV000000000000000000000000000000000000=", Address: "10.0.0.1/32", MTU: 1420,
					AWGObfuscation: storage.AWGObfuscation{Jc: 4, H1: "10-20", H2: "2", H3: "3", H4: "4"}},
				Peer: storage.AWGPeer{PublicKey: "peerkey000000000000000000000000000000000000=",
					Endpoint: "192.0.2.7:51820", AllowedIPs: []string{"0.0.0.0/0"}}}
			if err := store.Create(old); err != nil {
				t.Fatal(err)
			}
			orch := orchestrator.New(store, nil, op, NewMockStateManager(), wan.NewModel(), nil)
			orch.LoadState(context.Background())
			s := &ServiceImpl{store: store, state: NewMockStateManager(), nwgOperator: op, orch: orch}

			upd := *old
			upd.Interface.PrivateKey = "NEWPRIV000000000000000000000000000000000000="
			upd.Interface.HeaderProtectionKey = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="

			err := s.Update(context.Background(), old, &upd)
			if err == nil || !strings.Contains(err.Error(), "start on path switch") {
				t.Fatalf("err = %v, ждали отказ запуска по новому пути", err)
			}
			if errors.Is(err, tunnel.ErrAddressInUse) != refuse {
				t.Fatalf("причина отказа прежнего туннеля: %v", err)
			}
			mu.Lock()
			all := strings.Join(bodies, "\n")
			mu.Unlock()
			if strings.LastIndex(all, "OLDPRIV") < strings.Index(all, "NEWPRIV") {
				t.Fatalf("прежний ключ не возвращён: %s", all)
			}
			// Прежний поднят перезапуском — рукопожатия у него ещё нет.
			if got := !orch.QuiescentUntil("awg20").IsZero(); got == refuse {
				t.Errorf("окно подъёма %v", got)
			}
			if got := ups(); got != 1 {
				t.Fatalf("прежний туннель запускали %d раз, ждали 1", got)
			}

			refused.Store(false)
			if err := s.Start(context.Background(), "awg20"); err != nil {
				t.Fatal(err)
			}
			want := 1 // поднят — «Запустить» пустой
			if refuse {
				want = 2
			}
			if got := ups(); got != want {
				t.Fatalf("после «Запустить» up отправлен %d раз, ждали %d", got, want)
			}
		})
	}
}
