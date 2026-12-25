package nwg

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"strings"
	"testing"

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

const fullPeer = `{"key":"pk","preshared-key":"psk","endpoint":{"address":"` + newServer + `"},"allow-ips":[{"address":"0.0.0.0","mask":"0"}]}`

// Пир снят и поставлен целиком одним запросом, адрес сервера — в ядро, и лишь
// затем keepalive своим запросом: он сразу начинает рукопожатие.
func TestSyncPeer_EndpointChanged_RenewsPeer(t *testing.T) {
	for _, tc := range []struct {
		up  bool
		isp string
	}{{true, ""}, {true, "PPPoE0"}, {false, ""}} {
		t.Run(fmt.Sprintf("up=%v via=%q", tc.up, tc.isp), func(t *testing.T) {
			o, _, _, f, srv := newLifecycleOperator(t, true, true)
			f.SetDetail("Wireguard0", peerDetail("pk"))
			wg := stubWGTool(t, srv.log, "/opt/bin/wg", nil)
			stored, prev := renewStored()
			stored.ISPInterface = tc.isp
			if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, tc.up); err != nil {
				t.Fatal(err)
			}
			wantPosts(t, srv,
				"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(fullPeer)+","+
					peerCmd(`{"key":"pk","connect":{"via":"`+tc.isp+`"}}`)+"]",
				"["+peerCmd(`{"key":"pk","keepalive-interval":{"interval":25}}`)+"]")
			events := []string{"rci-batch", "wg set nwg0 peer pk endpoint " + newServer, "rci-batch"}
			if !tc.up { // устройства нет — wg звать незачем
				events = []string{"rci-batch", "rci-batch"}
			}
			if got := srv.log.list(); !reflect.DeepEqual(got, events) {
				t.Fatalf("порядок %v, ожидался %v (wg=%v)", got, events, *wg)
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	wantPosts(t, srv, "["+peerCmd(strings.Replace(fullPeer, `{"key"`, `{"keepalive-interval":{"interval":25},"key"`, 1))+"]")
	if len(*wg) != 0 {
		t.Fatalf("wg: %v", *wg)
	}
}

// Отказ wg set: адрес IPv4 поставит NDMS — правка проходит, keepalive уходит.
func TestSyncPeer_Renew_KernelEndpointRefused_NotAnError(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, nil, "/opt/bin/wg", func(context.Context, string, ...string) error { return errors.New("no such device") })
	stored, prev := renewStored()
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); len(got) != 2 || !strings.Contains(got[1], "keepalive-interval") {
		t.Fatalf("keepalive не ушёл: %v", got)
	}
}

// Новый сервер по IPv6: в NDMS — заглушка, настоящий адрес — wg set, keepalive
// после него: раньше рукопожатие ушло бы на заглушку.
func TestSyncPeer_Renew_IPv6(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, srv.log, "/opt/bin/wg", nil)
	stored, prev := renewStored()
	stored.Peer.Endpoint = "[2001:db8::7]:2408"
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	got, _ := srv.sent()
	if !strings.Contains(got[0], `"no":true`) || !strings.Contains(got[0], ndmsEndpointPlaceholder) || strings.Contains(got[0], "keepalive") {
		t.Fatalf("батч: %s", got[0])
	}
	want := []string{"rci-batch", "wg set nwg0 peer pk endpoint [2001:db8::7]:2408", "rci-batch"}
	if ev := srv.log.list(); !reflect.DeepEqual(ev, want) {
		t.Fatalf("порядок %v, ожидался %v", ev, want)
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
		if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err == nil {
			t.Fatal("отказ пира не дошёл до вызывающего")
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
	full := strings.Replace(fullPeer, `"endpoint":{"address":"`+newServer+`"},`, "", 1)
	srv.mu.Lock()
	srv.bodies = srv.bodies[:2]
	srv.mu.Unlock()
	wantPosts(t, srv,
		"["+peerCmd(`{"key":"leftover","no":true}`)+","+peerCmd(full)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(`{"key":"pk","keepalive-interval":{"interval":25}}`)+"]")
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
	if err := o.SyncPeer(ctx, iface, stored, prev, false); err == nil {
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, stored.Peer, true); err != nil {
		t.Fatal(err)
	}
	wantPosts(t, srv,
		"["+peerCmd(fullPeer)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(`{"key":"pk","keepalive-interval":{"interval":25}}`)+"]")
}

func TestSyncPeer_Renew_KeepaliveRefused_IsError(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, nil, "/opt/bin/wg", nil)
	srv.respond = func(body string) (string, bool) { return refuse(1, 0), strings.Contains(body, "keepalive") }
	stored, prev := renewStored()
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err == nil {
		t.Fatal("отказ keepalive не дошёл до вызывающего")
	}
}

// Отказ снять (пира уже нет) и отказ сетей IPv6 (компонента нет) новому пиру не
// мешают.
func TestSyncPeer_Renew_ToleratesRefusedNoAndIPv6(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, nil, "/opt/bin/wg", nil)
	srv.respond = func(body string) (string, bool) { return refuse(4, 0, 3), !strings.Contains(body, "keepalive") }
	stored, prev := renewStored()
	stored.Peer.AllowedIPs = []string{"0.0.0.0/0", "::/0"}
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	got, _ := srv.sent()
	if len(got) != 2 || !strings.HasSuffix(strings.TrimSpace(got[0]), peerCmd(`{"allow-ips":[{"address":"::","mask":"0"}],"key":"pk"}`)+"]") {
		t.Fatalf("сети IPv6 — последней командой: %v", got)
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
		stubWGTool(t, srv.log, "/opt/bin/wg", nil)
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
		if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
			t.Fatal(err)
		}
		if !strings.Contains(slotAtPost, newServer) || strings.Contains(slotAtPost, prev.Endpoint) {
			t.Fatalf("слот к моменту пира: %q", slotAtPost)
		}
		local := ""
		for _, ev := range srv.log.list() {
			if a, ok := strings.CutPrefix(ev, "wg set nwg0 peer pk endpoint "); ok {
				local = a
			}
		}
		if !strings.HasPrefix(local, "127.0.0.1:") {
			t.Fatalf("в ядро ушёл не адрес слота: %v", srv.log.list())
		}
		wantPosts(t, srv,
			"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(strings.Replace(fullPeer, newServer, local, 1))+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
			"["+peerCmd(`{"key":"pk","keepalive-interval":{"interval":25}}`)+"]")
	})
	t.Run("слота нет", func(t *testing.T) {
		o, stub, _, f, srv := newLifecycleOperator(t, false, false)
		f.SetDetail("Wireguard0", peerDetail("pk"))
		wg := stubWGTool(t, nil, "/opt/bin/wg", nil)
		stored, prev := renewStored()
		if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
			t.Fatal(err)
		}
		got, _ := srv.sent()
		if strings.Contains(got[0], "endpoint") || strings.Contains(got[0], "connect") || !strings.Contains(got[0], "allow-ips") {
			t.Fatalf("батч: %s", got[0])
		}
		if stub.addWrites() != 0 || len(*wg) != 0 {
			t.Fatalf("слот %d, wg %v", stub.addWrites(), *wg)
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
		if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err == nil {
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
