package nwg

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// F1079: endpoint сменил человек — пир ставится заново: у прежнего жив сеанс
// со старым сервером, и новый молчал бы ~16 с.

const newServer = "198.51.100.7:2408"

func peerDetail(keys ...string) json.RawMessage {
	peers := make([]string, 0, len(keys))
	for _, k := range keys {
		peers = append(peers, `{"public-key":"`+k+`"}`)
	}
	return json.RawMessage(`{"wireguard":{"peer":[` + strings.Join(peers, ",") + `]}}`)
}

func peerCmd(peer string) string {
	return `{"interface":{"name":"Wireguard0","wireguard":{"peer":` + peer + `}}}`
}

// wantPosts сверяет POST'ы поэлементно, по порядку.
func wantPosts(t *testing.T, srv *rciBatchServer, want ...string) {
	t.Helper()
	got, _ := srv.sent()
	if len(got) != len(want) {
		t.Fatalf("POST'ов %d, ожидалось %d:\n%s", len(got), len(want), strings.Join(got, "\n"))
	}
	for i := range want {
		var g, w any
		if err := json.Unmarshal([]byte(got[i]), &g); err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal([]byte(want[i]), &w); err != nil {
			t.Fatal(err)
		}
		if !reflect.DeepEqual(g, w) {
			t.Fatalf("POST %d:\n%s\nожидался:\n%s", i, got[i], want[i])
		}
	}
}

// confirmed — подтверждение тем же оператором: по этому списку SyncPeer судит о
// пирах.
func confirmed(t *testing.T, o *OperatorNativeWG, stored *storage.AWGTunnel) query.Confirmed {
	t.Helper()
	iface, err := o.RequireIface(context.Background(), stored)
	if err != nil {
		t.Fatal(err)
	}
	return iface
}

func renewStored() (stored *storage.AWGTunnel, prev storage.AWGPeer) {
	stored = nwgStored(awgObfuscatedIface())
	stored.Peer.PresharedKey = "psk"
	stored.Peer.PersistentKeepalive = "25"
	prev = stored.Peer
	stored.Peer.Endpoint = newServer
	return stored, prev
}

// barePeer — пир первого запроса, peerNets — то, с чем он начинает рукопожатие.
const (
	barePeer = `{"key":"pk","preshared-key":"psk","endpoint":{"address":"` + newServer + `"}}`
	peerNets = `{"key":"pk","allow-ips":[{"address":"0.0.0.0","mask":"0"}],"keepalive-interval":{"interval":25}}`
)

// peerAddrs — адрес пира pk в чтениях по порядку (последний повторяется); в
// log — отметка о каждом. Первым в списке — чужой пир с готовым адресом.
func peerAddrs(f *query.FakeNDMS, log *eventLog, addrs ...string) {
	f.OnPeerRead(func(n int) (json.RawMessage, error) {
		addr := addrs[min(n, len(addrs))-1]
		log.add("адрес " + addr)
		return json.RawMessage(`[{"public-key":"other","remote-endpoint-address":"198.51.100.7"},` +
			`{"public-key":"pk","remote-endpoint-address":"` + addr + `"}]`), nil
	})
}

func wantEvents(t *testing.T, srv *rciBatchServer, want ...string) {
	t.Helper()
	if got := srv.log.list(); !reflect.DeepEqual(got, want) {
		t.Fatalf("порядок %v, ожидался %v", got, want)
	}
}

// Пир снят и поставлен одним запросом; сети и keepalive, с которыми он начинает
// рукопожатие, — вторым, когда NDMS отдал ядру адрес сервера.
func TestSyncPeer_EndpointChanged_RenewsPeer(t *testing.T) {
	for _, tc := range []struct {
		up  bool
		isp string
	}{{true, ""}, {true, "PPPoE0"}, {false, ""}} {
		t.Run(fmt.Sprintf("up=%v via=%q", tc.up, tc.isp), func(t *testing.T) {
			o, _, _, f, srv := newLifecycleOperator(t, true, true)
			f.SetDetail("Wireguard0", peerDetail("pk"))
			wg := stubWGTool(t, nil, "/opt/bin/wg", nil)
			peerAddrs(f, srv.log, "0.0.0.0", "198.51.100.7")
			stored, prev := renewStored()
			stored.ISPInterface = tc.isp
			if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, tc.up); err != nil {
				t.Fatal(err)
			}
			wantPosts(t, srv,
				"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(barePeer)+","+
					peerCmd(`{"key":"pk","connect":{"via":"`+tc.isp+`"}}`)+"]",
				"["+peerCmd(peerNets)+"]")
			if tc.up {
				wantEvents(t, srv, "rci-batch", "адрес 0.0.0.0", "адрес 198.51.100.7", "rci-batch")
			} else { // адреса не будет до запуска
				wantEvents(t, srv, "rci-batch", "rci-batch")
			}
			if len(*wg) != 0 {
				t.Fatalf("wg: %v", *wg)
			}
		})
	}
}

// Правка без смены сервера пира не трогает: сеанс рвать незачем.
func TestSyncPeer_SameEndpoint_KeepsPeer(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	wg := stubWGTool(t, nil, "/opt/bin/wg", nil)
	stored, _ := renewStored()
	prev := stored.Peer
	prev.PersistentKeepalive = "15"
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	wantPosts(t, srv, "["+peerCmd(`{"key":"pk","preshared-key":"psk","endpoint":{"address":"`+newServer+`"},`+
		`"allow-ips":[{"address":"0.0.0.0","mask":"0"}],"keepalive-interval":{"interval":25}}`)+"]")
	if len(*wg) != 0 {
		t.Fatalf("wg: %v", *wg)
	}
}

// Адрес прочитать не вышло: его всё равно поставит NDMS — правка проходит, сети
// уходят.
func TestSyncPeer_Renew_AddressUnread_NotAnError(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	f.OnPeerRead(func(int) (json.RawMessage, error) { return nil, errors.New("нет такой команды") })
	stored, prev := renewStored()
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); len(got) != 2 || !strings.Contains(got[1], "allow-ips") {
		t.Fatalf("сети не ушли: %v", got)
	}
}

// Сети уходят и без keepalive.
func TestSyncPeer_Renew_NoKeepalive_NetsSent(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	peerAddrs(f, srv.log, "198.51.100.7")
	stored, prev := renewStored()
	stored.Peer.PersistentKeepalive = "0"
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	wantPosts(t, srv,
		"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(barePeer)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(`{"key":"pk","allow-ips":[{"address":"0.0.0.0","mask":"0"}]}`)+"]")
}

// Новый сервер по IPv6: в NDMS — заглушка, и сети с keepalive снова пишут её
// ядру. Настоящий адрес ставится один раз — после них. В списке пиров NDMS у
// IPv6-сервера всегда адрес заглушки (KN-1810).
func TestSyncPeer_Renew_IPv6(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, srv.log, "/opt/bin/wg", nil)
	peerAddrs(f, srv.log, "127.0.0.1")
	stored, prev := renewStored()
	stored.Peer.Endpoint = "[2001:db8::7]:2408"
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	got, _ := srv.sent()
	if !strings.Contains(got[0], `"no":true`) || !strings.Contains(got[0], ndmsEndpointPlaceholder) || !strings.Contains(got[1], "allow-ips") {
		t.Fatalf("батчи: %v", got)
	}
	wantEvents(t, srv, "rci-batch", "адрес 127.0.0.1", "rci-batch", "wg set nwg0 peer pk endpoint [2001:db8::7]:2408")
}

// Пир с IPv6-сервером стоит, правка меняет сети или keepalive: NDMS отдаёт ядру
// заглушку, и последним уходит прежний адрес. Имя сервера при этом может и не
// резолвиться — тогда это последний известный адрес.
func TestSyncPeer_IPv6_FieldsChanged_KernelEndpointLast(t *testing.T) {
	for name, tc := range map[string]struct {
		endpoint   string
		resolveErr error
		bound      string
	}{
		"адрес":             {"[2001:db8::7]:2408", nil, ""},
		"с привязкой к WAN": {"[2001:db8::7]:2408", nil, "ISP"},
		"имя":               {"v6.example:2408", nil, ""},
		"имя не резолвится": {"v6.example:2408", errors.New("нет DNS"), ""},
	} {
		t.Run(name, func(t *testing.T) {
			o, _, _, f, srv := newLifecycleOperator(t, true, true)
			f.SetDetail("Wireguard0", peerDetail("pk"))
			stubWGTool(t, srv.log, "/opt/bin/wg", nil)
			o.resolveFn = func(string) (string, int, error) { return "2001:db8::7", 2408, tc.resolveErr }
			stored, _ := renewStored()
			stored.Peer.Endpoint = tc.endpoint
			stored.ISPInterface = tc.bound
			prev := stored.Peer
			prev.PersistentKeepalive = "15"
			o.guardRegister(stored.ID, guardEntry{iface: "nwg0", pubkey: "pk", endpoint: "[2001:db8::7]:2408", spec: tc.endpoint, name: "Wireguard0"})
			if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
				t.Fatal(err)
			}
			got := srv.log.list()
			if len(got) < 2 || got[len(got)-1] != "wg set nwg0 peer pk endpoint [2001:db8::7]:2408" || got[len(got)-2] != "rci-batch" {
				t.Fatalf("порядок: %v", got)
			}
			if posts, _ := srv.sent(); strings.Contains(strings.Join(posts, ""), `"no":true`) {
				t.Fatalf("пир снят: %v", posts)
			}
		})
	}
}

// Запуск с IPv6: wg set — последним, после connect и up: они отдают ядру заглушку.
func TestStart_IPv6_KernelEndpointLast(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, srv.log, "/opt/bin/wg", nil)
	peerAddrs(f, srv.log, "127.0.0.1")
	stored := nwgStored(awgObfuscatedIface())
	stored.Peer.Endpoint = "[2001:db8::7]:2408"
	o.resolveFn = func(string) (string, int, error) { return "2001:db8::7", 2408, nil }
	if err := o.Start(context.Background(), stored); err != nil {
		t.Fatal(err)
	}
	wantEvents(t, srv, "rci-batch", "адрес 127.0.0.1", "wg set nwg0 peer pk endpoint [2001:db8::7]:2408")
}

// Пока новый пир ждёт адреса, страж по прежней записи вернул бы снятого.
func TestSyncPeer_Renew_GuardPausedWhileWaiting(t *testing.T) {
	o, _, _, f, _ := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("OLD"))
	wg := stubGuardWG(t, "", nil) // прежнего пира в ядре нет
	stored, prev := renewStored()
	prev.PublicKey = "OLD"
	o.guardRegister(stored.ID, guardEntry{iface: "nwg0", pubkey: "OLD", endpoint: "[2001:db8::1]:1", spec: "[2001:db8::1]:1", name: "Wireguard0"})
	stale, _ := o.guardGet(stored.ID)
	swept := false
	f.OnPeerRead(func(int) (json.RawMessage, error) {
		swept = true
		o.guardSweep(context.Background())
		if o.guardCurrent(stored.ID, stale) { // проход, начатый до правки
			t.Error("запись прежнего пира ещё годна")
		}
		return json.RawMessage(`[{"public-key":"pk","remote-endpoint-address":"198.51.100.7"}]`), nil
	})
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	if !swept || len(*wg) != 0 {
		t.Fatalf("проход во время ожидания: %v, wg %v", swept, *wg)
	}
}

// Пир возвращён на место — страж снова следит.
func TestEnsurePeer_GuardResumed(t *testing.T) {
	o, _, _, f, _ := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail())
	wg := stubGuardWG(t, "pk\t127.0.0.1:1\n", nil)
	stored, _ := renewStored()
	o.guardRegister(stored.ID, guardEntry{iface: "nwg0", pubkey: "pk", endpoint: "[2001:db8::1]:1", spec: "[2001:db8::1]:1", name: "Wireguard0"})
	if err := o.ensurePeer(context.Background(), confirmed(t, o, stored), stored); err != nil {
		t.Fatal(err)
	}
	o.guardSweep(context.Background())
	if len(*wg) != 1 {
		t.Fatalf("страж не вернулся: %v", *wg)
	}
}

// RCI завис посреди замены: предел один на всю операцию, а отмена клиентского
// запроса её не обрывает.
func TestSyncPeer_Renew_HungRCI_Bounded(t *testing.T) {
	orig := renewLimit
	renewLimit = 50 * time.Millisecond
	t.Cleanup(func() { renewLimit = orig })
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	hung := make(chan struct{})
	t.Cleanup(func() { close(hung) })
	srv.respond = func(string) (string, bool) { <-hung; return "", false }
	stored, prev := renewStored()
	iface := confirmed(t, o, stored)
	start := time.Now()
	if _, err := o.SyncPeer(context.Background(), iface, stored, prev, true); !errors.Is(err, context.DeadlineExceeded) || !errors.Is(err, ErrPeerLost) {
		t.Fatalf("SyncPeer: %v", err)
	}
	f.SetDetail("Wireguard0", peerDetail())
	if err := o.ensurePeer(context.Background(), confirmed(t, o, stored), stored); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("ensurePeer: %v", err)
	}
	if took := time.Since(start); took > 20*time.Second { // таймаут одного запроса — 30 с
		t.Fatalf("предел не общий: %s", took)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	rctx, rcancel := renewCtx(ctx)
	defer rcancel()
	if rctx.Err() != nil {
		t.Fatal("отмена запроса обрывает замену")
	}
}

// Правки двух туннелей: чтение пиров одного не гасит пометку другого.
func TestReadPeers_TouchedPerInterface(t *testing.T) {
	o, _, _, f, _ := newLifecycleOperator(t, true, true)
	f.Add(ndms.Interface{ID: "Wireguard1", Type: "Wireguard"})
	f.SetDetail("Wireguard0", peerDetail("pk"))
	other := nwgStored(awgObfuscatedIface())
	other.NWGIndex = 1
	ctx := query.WithActionList(context.Background())
	stored, prev := renewStored()
	iface, err := o.RequireIface(ctx, stored)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := o.SyncPeer(ctx, iface, stored, prev, false); err != nil {
		t.Fatal(err)
	}
	f.SetDetail("Wireguard0", peerDetail("fresh"))
	_ = o.readPeers(ctx, confirmed(t, o, other))
	if got := o.readPeers(ctx, iface); !reflect.DeepEqual(got.keys, []string{"fresh"}) {
		t.Fatalf("устаревший список: %v", got.keys)
	}
}

// Демон упал между двумя запросами: пир есть, а сетей у него нет. Start ставит
// его заново; пира с сетями и пира, чьих настроек не прочитать, не трогает.
func TestStart_PeerWithoutNets_Renewed(t *testing.T) {
	for name, tc := range map[string]struct {
		rc      string
		renewed bool
	}{
		"без сетей":       {`{"wireguard":{"peer":[{"key":"other","allow-ips":[{"address":"10.0.0.0","mask":"8"}]},{"key":"pk"}]}}`, true},
		"с сетями":        {`{"wireguard":{"peer":[{"key":"pk","allow-ips":[{"address":"0.0.0.0","mask":"0.0.0.0"}]}]}}`, false},
		"нет в rc":        {`{"wireguard":{"peer":[]}}`, false},
		"без сетей чужой": {`{"wireguard":{"peer":[{"key":"other"},{"key":"pk","allow-ips":[{"address":"0.0.0.0","mask":"0.0.0.0"}]}]}}`, false},
	} {
		t.Run(name, func(t *testing.T) {
			o, _, _, f, srv := newLifecycleOperator(t, true, true)
			f.SetDetail("Wireguard0", peerDetail("pk"))
			f.SetRC("Wireguard0", json.RawMessage(tc.rc))
			stored, _ := renewStored()
			if got := o.PeerLost(context.Background(), stored); got != tc.renewed {
				t.Errorf("PeerLost = %v", got)
			}
			if err := o.Start(context.Background(), stored); err != nil {
				t.Fatal(err)
			}
			got, _ := srv.sent()
			if renewed := strings.Contains(got[0], `{"key":"pk","no":true}`) && strings.Contains(got[1], "allow-ips"); renewed != tc.renewed {
				t.Fatalf("POST'ы: %v", got)
			}
		})
	}
}

// Пир потерян, только если это прочитано: пира нет в списке роутера. Интерфейса
// нет, список не прочитан — не потерян.
func TestPeerLost(t *testing.T) {
	for name, tc := range map[string]struct {
		prepare func(*query.FakeNDMS)
		want    bool
	}{
		"пира нет":           {func(f *query.FakeNDMS) { f.SetDetail("Wireguard0", peerDetail()) }, true},
		"пир чужой":          {func(f *query.FakeNDMS) { f.SetDetail("Wireguard0", peerDetail("other")) }, true},
		"интерфейса нет":     {func(f *query.FakeNDMS) { f.Remove("Wireguard0") }, false},
		"список не читается": {func(f *query.FakeNDMS) { f.FailList(errors.New("нет ответа")) }, false},
	} {
		t.Run(name, func(t *testing.T) {
			o, _, _, f, _ := newLifecycleOperator(t, true, true)
			tc.prepare(f)
			stored, _ := renewStored()
			if got := o.PeerLost(context.Background(), stored); got != tc.want {
				t.Fatalf("PeerLost = %v", got)
			}
		})
	}
}

// Сервер и привязка одной правкой: слот пересобирается раньше, чем via на
// роутере сменится, — его привязка из записи, а не с роутера. Привязку сняли —
// прежняя, ещё стоящая на роутере, за выбор NDMS не сходит.
func TestSyncPeer_Renew_ProxySlot_BindFromRecord(t *testing.T) {
	for name, tc := range map[string]struct{ key, isp, via, rc, bind string }{
		"привязка сменилась":         {"pk", "Wireguard2", "Wireguard1", `{"via":"Wireguard1"}`, "nwg2"},
		"пира с via нет":             {"pk", "Wireguard2", "", `{}`, "nwg2"},
		"привязка снята":             {"pk", "", "Wireguard1", `{"via":"Wireguard1"}`, ""},
		"привязка снята, ключ новый": {"OLD", "", "Wireguard1", `{"via":"Wireguard1"}`, ""},
		"WAN выбран роутером":        {"pk", "", "Wireguard1", `{}`, "nwg1"},
		"WAN выбран, ключ новый":     {"OLD", "", "Wireguard1", `{}`, "nwg1"},
	} {
		t.Run(name, func(t *testing.T) {
			o, stub, _, f, srv := newLifecycleOperator(t, false, false)
			f.Add(ndms.Interface{ID: "Wireguard1", Type: "Wireguard"})
			f.Add(ndms.Interface{ID: "Wireguard2", Type: "Wireguard"})
			f.SetDetail("Wireguard0", json.RawMessage(`{"wireguard":{"peer":[{"public-key":"`+tc.key+`","via":"`+tc.via+`"}]}}`))
			f.SetRC("Wireguard0", json.RawMessage(`{"wireguard":{"peer":[{"key":"`+tc.key+`","connect":`+tc.rc+`}]}}`))
			peerAddrs(f, srv.log, "127.0.0.1")
			if _, err := o.kmod.AddTunnel("awg0", defaultCfg()); err != nil {
				t.Fatal(err)
			}
			stored, prev := renewStored()
			stored.ISPInterface = tc.isp
			prev.PublicKey = tc.key
			if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
				t.Fatal(err)
			}
			added := ""
			for _, w := range stub.writes {
				if w.path == "/proc/awg_proxy/add" {
					added = w.body
				}
			}
			_, bind, _ := strings.Cut(added, "BIND=")
			if bind, _, _ = strings.Cut(strings.TrimSpace(bind), " "); bind != tc.bind || added == "" {
				t.Fatalf("BIND=%q, ожидался %q: %s", bind, tc.bind, added)
			}
		})
	}
}

// Привязка каждого слота awg_proxy — из дерева rc, а оно дорогое: туннели,
// запущенные подряд, делят одно чтение. Своя запись пира дерево старит — в
// том числе одна привязка.
func TestBindIface_RCReadShared(t *testing.T) {
	ctx := context.Background()
	for name, write := range map[string]func(*OperatorNativeWG, query.Confirmed, *storage.AWGTunnel) error{
		"замена пира": func(o *OperatorNativeWG, iface query.Confirmed, st *storage.AWGTunnel) error {
			prev := st.Peer
			prev.Endpoint = "198.51.100.1:1"
			_, err := o.SyncPeer(ctx, iface, st, prev, false)
			return err
		},
		"привязка": func(o *OperatorNativeWG, iface query.Confirmed, st *storage.AWGTunnel) error {
			bound := *st
			bound.ISPInterface = "Wireguard1"
			_, err := o.SyncPeer(ctx, iface, &bound, st.Peer, false)
			return err
		},
	} {
		t.Run(name, func(t *testing.T) {
			o, _, _, f, srv := newLifecycleOperator(t, false, false)
			f.Add(ndms.Interface{ID: "Wireguard1", Type: "Wireguard"})
			f.Add(ndms.Interface{ID: "Wireguard2", Type: "Wireguard"})
			for _, id := range []string{"Wireguard0", "Wireguard2"} {
				f.SetDetail(id, json.RawMessage(`{"wireguard":{"peer":[{"public-key":"pk","via":"Wireguard1"}]}}`))
				f.SetRC(id, json.RawMessage(`{"wireguard":{"peer":[{"key":"pk","allow-ips":[{"address":"0.0.0.0","mask":"0"}]}]}}`))
			}
			first, second := nwgStored(awgObfuscatedIface()), nwgStored(awgObfuscatedIface())
			second.NWGIndex = 2
			for _, st := range []*storage.AWGTunnel{first, second} {
				if err := o.ensurePeer(ctx, confirmed(t, o, st), st); err != nil {
					t.Fatal(err)
				}
				if got := o.bindIface(ctx, st); got != "nwg1" {
					t.Fatalf("привязка %q", got)
				}
			}
			if n := f.RCListCalls(); n != 1 {
				t.Fatalf("чтений rc %d, ожидалось одно на всех", n)
			}
			srv.respond = func(string) (string, bool) { // дерево читают и посреди записи
				o.readRCPeers(ctx, "Wireguard0")
				return "", false
			}
			if err := write(o, confirmed(t, o, first), first); err != nil {
				t.Fatal(err)
			}
			f.SetRC("Wireguard0", json.RawMessage(`{"wireguard":{"peer":[{"key":"pk","connect":{"via":"Wireguard1"}}]}}`))
			if got := o.bindIface(ctx, first); got != "" {
				t.Fatalf("дерево rc старше своей записи: привязка %q", got)
			}
		})
	}
}

// refuse — отказ элемента батча вложенным статусом, как отвечает NDMS.
func refuse(n int, bad ...int) string {
	out := make([]string, n)
	for i := range out {
		out[i] = `{}`
	}
	for _, i := range bad {
		out[i] = `{"interface":{"wireguard":{"peer":{"status":[{"status":"error","message":"no input"}]}}}}`
	}
	return "[" + strings.Join(out, ",") + "]"
}

// Пир снят, а новый отвергнут: ошибка наружу, страж снят (его команда по ключу
// создала бы пустого пира), и пира ставит ближайший Start — раньше любой
// команды по ключу. Оставшийся чужой ключ прошлой попытки снимается.
func TestSyncPeer_Renew_Refused_StartRestoresPeer(t *testing.T) {
	for _, bad := range []int{1, 2} { // пир, connect
		o, _, _, f, srv := newLifecycleOperator(t, true, true)
		f.SetDetail("Wireguard0", peerDetail("pk"))
		wg := stubWGTool(t, nil, "/opt/bin/wg", nil)
		stored, prev := renewStored()
		o.guardRegister(stored.ID, guardEntry{iface: "nwg0", pubkey: "pk", name: "Wireguard0", mode: guardNDMS})
		srv.respond = func(string) (string, bool) { return refuse(3, bad), true }
		if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); !errors.Is(err, ErrPeerLost) {
			t.Fatalf("отказ пира не дошёл до вызывающего: %v", err)
		}
		if got, _ := srv.sent(); len(got) != 1 || len(*wg) != 0 {
			t.Fatalf("после отказа: POST'ов %d, wg %v", len(got), *wg)
		}
		if o.guardHas(stored.ID) {
			t.Fatal("страж остался")
		}
	}

	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("leftover"))
	stored, _ := renewStored()
	if err := o.Start(context.Background(), stored); err != nil {
		t.Fatal(err)
	}
	got, _ := srv.sent()
	if len(got) < 3 {
		t.Fatalf("POST'ы: %v", got)
	}
	srv.mu.Lock()
	srv.bodies = srv.bodies[:2]
	srv.mu.Unlock()
	wantPosts(t, srv,
		"["+peerCmd(`{"key":"leftover","no":true}`)+","+peerCmd(`{"key":"pk","preshared-key":"psk"}`)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(peerNets)+"]")
}

// Смена пути: замена сорвалась, и Start возвращает прежнюю запись в том же
// действии. Список действия снят до замены и о пропаже не знает — нужен свежий.
func TestStart_AfterFailedRenew_SameAction_RestoresPeer(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stored, prev := renewStored()
	ctx := query.WithActionList(context.Background())
	iface, err := o.RequireIface(ctx, stored)
	if err != nil {
		t.Fatal(err)
	}
	srv.respond = func(string) (string, bool) { return refuse(3, 1), true }
	if _, err := o.SyncPeer(ctx, iface, stored, prev, false); err == nil {
		t.Fatal("ожидался отказ")
	}
	srv.respond = nil
	f.SetDetail("Wireguard0", peerDetail())
	if err := o.Start(ctx, stored); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); !strings.Contains(got[1], `"preshared-key":"psk"`) {
		t.Fatalf("пир не поставлен до запуска: %v", got[1:])
	}
}

// Пир на месте — Start его не трогает. Список без ключей пиров ничего не
// доказывает: пира не считаем пропавшим.
func TestStart_PeerPresent_NotRenewed(t *testing.T) {
	for _, keys := range [][]string{{"pk"}, {""}} {
		o, _, _, f, srv := newLifecycleOperator(t, true, true)
		f.SetDetail("Wireguard0", peerDetail(keys...))
		if err := o.Start(context.Background(), nwgStored(awgObfuscatedIface())); err != nil {
			t.Fatal(err)
		}
		if got, _ := srv.sent(); len(got) != 1 || strings.Contains(got[0], "allow-ips") {
			t.Fatalf("%q: %v", keys, got)
		}
	}
}

// Прошлая правка оставила туннель без пира: любая следующая правка пира ставит
// его целиком, а не дополняет пустого.
func TestSyncPeer_PeerLost_Renews(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail())
	stubWGTool(t, nil, "/opt/bin/wg", nil)
	stored, _ := renewStored()
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, stored.Peer, true); err != nil {
		t.Fatal(err)
	}
	wantPosts(t, srv,
		"["+peerCmd(barePeer)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(peerNets)+"]")
}

// Сети отвергнуты: ошибка наружу, и вызывающий знает, что пира надо вернуть;
// страж снят.
func TestSyncPeer_Renew_NetsRefused(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	peerAddrs(f, srv.log, "203.0.113.10")
	srv.respond = func(body string) (string, bool) { return refuse(1, 0), strings.Contains(body, "allow-ips") }
	stored, prev := renewStored()
	stored.Peer.Endpoint = "vpn.example.com:2408" // имя — под стражем
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); !errors.Is(err, ErrPeerLost) {
		t.Fatalf("отказ сетей не дошёл до вызывающего: %v", err)
	}
	if got, _ := srv.sent(); len(got) != 2 {
		t.Fatalf("POST'ы: %v", got)
	}
	if o.guardHas(stored.ID) {
		t.Fatal("страж остался")
	}
}

// Отказ снять (пира уже нет) и отказ сетей IPv6 (компонента нет) новому пиру не
// мешают.
func TestSyncPeer_Renew_ToleratesRefusedNoAndIPv6(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	peerAddrs(f, srv.log, "198.51.100.7")
	srv.respond = func(body string) (string, bool) {
		if strings.Contains(body, "allow-ips") {
			return refuse(2, 1), true
		}
		return refuse(3, 0), true
	}
	stored, prev := renewStored()
	stored.Peer.AllowedIPs = []string{"0.0.0.0/0", "::/0"}
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); len(got) != 2 {
		t.Fatalf("POST'ы: %v", got)
	}
	got, _ := srv.sent()
	var cmds []json.RawMessage
	if err := json.Unmarshal([]byte(got[1]), &cmds); err != nil || len(cmds) != 2 ||
		string(cmds[1]) != peerCmd(`{"allow-ips":[{"address":"::","mask":"0"}],"key":"pk"}`) {
		t.Fatalf("сети IPv6 — своей командой: %s", got[1])
	}
}

// Адрес нового сервера не получен: прежний пир остаётся со своим.
func TestSyncPeer_EndpointUnresolved_KeepsPeer(t *testing.T) {
	stubResolveGap(t)
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	o.resolveFn = func(string) (string, int, error) { return "", 0, errors.New("dns") }
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stored, prev := renewStored()
	stored.Peer.Endpoint = "vpn.example.com:2408"
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); len(got) != 1 || strings.Contains(got[0], `"no"`) || strings.Contains(got[0], "endpoint") {
		t.Fatalf("прежний пир тронут: %v", got)
	}
}

// Proxy-путь: слот пересобирается под новый сервер ДО пира, пир получает адрес
// слота, а не сервера. Слота нет (туннель приостановлен) — ни адреса, ни
// connect: их поставит Start.
func TestSyncPeer_Renew_ProxySlot(t *testing.T) {
	t.Run("слот есть", func(t *testing.T) {
		o, stub, _, f, srv := newLifecycleOperator(t, false, false)
		f.SetDetail("Wireguard0", peerDetail("pk"))
		peerAddrs(f, srv.log, "0.0.0.0", "127.0.0.1")
		if _, err := o.kmod.AddTunnel("awg0", defaultCfg()); err != nil {
			t.Fatal(err)
		}
		o.resolveFn = func(string) (string, int, error) { return "198.51.100.7", 2408, nil }
		slotAtPost := ""
		srv.respond = func(string) (string, bool) {
			if slotAtPost == "" {
				slotAtPost = stub.listBody
			}
			return "", false
		}
		stored, prev := renewStored()
		if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
			t.Fatal(err)
		}
		if !strings.Contains(slotAtPost, newServer) || strings.Contains(slotAtPost, prev.Endpoint) {
			t.Fatalf("слот к моменту пира: %q", slotAtPost)
		}
		got, _ := srv.sent()
		_, local, _ := strings.Cut(got[0], `"address":"`)
		local, _, _ = strings.Cut(local, `"`)
		if !strings.HasPrefix(local, "127.0.0.1:") {
			t.Fatalf("у пира не адрес слота: %s", got[0])
		}
		wantPosts(t, srv,
			"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(strings.Replace(barePeer, newServer, local, 1))+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
			"["+peerCmd(peerNets)+"]")
		wantEvents(t, srv, "rci-batch", "адрес 0.0.0.0", "адрес 127.0.0.1", "rci-batch")
	})
	t.Run("слота нет", func(t *testing.T) {
		o, stub, _, f, srv := newLifecycleOperator(t, false, false)
		f.SetDetail("Wireguard0", peerDetail("pk"))
		stored, prev := renewStored()
		if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
			t.Fatal(err)
		}
		wantPosts(t, srv,
			"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(`{"key":"pk","preshared-key":"psk"}`)+"]",
			"["+peerCmd(peerNets)+"]")
		if stub.addWrites() != 0 {
			t.Fatalf("слот собран: %d", stub.addWrites())
		}
	})
	t.Run("слот не собрался", func(t *testing.T) {
		stubResolveGap(t)
		o, _, _, f, srv := newLifecycleOperator(t, false, false)
		f.SetDetail("Wireguard0", peerDetail("pk"))
		if _, err := o.kmod.AddTunnel("awg0", defaultCfg()); err != nil {
			t.Fatal(err)
		}
		o.resolveFn = func(string) (string, int, error) { return "", 0, errors.New("dns") }
		stored, prev := renewStored()
		if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err == nil {
			t.Fatal("ожидалась ошибка")
		}
		if got, _ := srv.sent(); len(got) != 0 {
			t.Fatalf("прежний пир тронут: %v", got)
		}
	})
}

// wg-obfuscator на прошивке без ASC: у нового пира — адрес релея.
func TestSyncPeer_Renew_ObfuscatedKeepsLoopback(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, false, false)
	f.SetDetail("Wireguard0", peerDetail("OLD"))
	stubWGTool(t, nil, "/opt/bin/wg", nil)
	stored, prev := renewStored()
	stored.Obfuscator = &storage.Obfuscator{LocalPort: 13255}
	stored.Peer.Endpoint, prev.Endpoint, prev.PublicKey = "127.0.0.1:13255", "127.0.0.1:13255", "OLD"
	if _, err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); !strings.Contains(got[0], `"endpoint":{"address":"127.0.0.1:13255"}`) || !strings.Contains(got[0], `{"key":"OLD","no":true}`) {
		t.Fatalf("батч: %s", got[0])
	}
}

// Рестарт демона (путь работающего proxy-туннеля): пропавший пир ставится до
// адреса слота, иначе адрес создал бы пустого.
func TestRestoreKmodTunnel_PeerLost(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, false, false)
	f.SetDetail("Wireguard0", peerDetail())
	stored, _ := renewStored()
	if err := o.RestoreKmodTunnel(context.Background(), stored); err != nil {
		t.Fatal(err)
	}
	got, _ := srv.sent()
	if len(got) != 3 || !strings.Contains(got[0], `"preshared-key":"psk"`) || !strings.Contains(got[2], "127.0.0.1:") {
		t.Fatalf("POST'ы: %v", got)
	}
}
