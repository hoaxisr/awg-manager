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
			if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, tc.up); err != nil {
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	wantPosts(t, srv,
		"["+peerCmd(`{"key":"pk","no":true}`)+","+peerCmd(barePeer)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(`{"key":"pk","allow-ips":[{"address":"0.0.0.0","mask":"0"}]}`)+"]")
}

// Новый сервер по IPv6: в NDMS — заглушка. wg set — после того, как NDMS отдал
// её ядру (иначе затрёт адрес), сети — после wg set.
func TestSyncPeer_Renew_IPv6(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	stubWGTool(t, srv.log, "/opt/bin/wg", nil)
	peerAddrs(f, srv.log, "0.0.0.0", "127.0.0.1")
	stored, prev := renewStored()
	stored.Peer.Endpoint = "[2001:db8::7]:2408"
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
		t.Fatal(err)
	}
	got, _ := srv.sent()
	if !strings.Contains(got[0], `"no":true`) || !strings.Contains(got[0], ndmsEndpointPlaceholder) {
		t.Fatalf("батч: %s", got[0])
	}
	wantEvents(t, srv, "rci-batch", "адрес 0.0.0.0", "адрес 127.0.0.1", "wg set nwg0 peer pk endpoint [2001:db8::7]:2408", "rci-batch")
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
		"["+peerCmd(barePeer)+","+peerCmd(`{"key":"pk","connect":{"via":""}}`)+"]",
		"["+peerCmd(peerNets)+"]")
}

// Сети отвергнуты: ошибка наружу, а пир снят — без сетей он выглядел бы целым,
// и ни следующая правка, ни Start его бы не восстановили. Страж снят с ним.
func TestSyncPeer_Renew_NetsRefused_PeerRemoved(t *testing.T) {
	o, _, _, f, srv := newLifecycleOperator(t, true, true)
	f.SetDetail("Wireguard0", peerDetail("pk"))
	peerAddrs(f, srv.log, "203.0.113.10")
	srv.respond = func(body string) (string, bool) { return refuse(1, 0), strings.Contains(body, "allow-ips") }
	stored, prev := renewStored()
	stored.Peer.Endpoint = "vpn.example.com:2408" // имя — под стражем
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err == nil {
		t.Fatal("отказ сетей не дошёл до вызывающего")
	}
	if got, _ := srv.sent(); len(got) != 3 || strings.TrimSpace(got[2]) != "["+peerCmd(`{"key":"pk","no":true}`)+"]" {
		t.Fatalf("POST'ы: %v", got)
	}
	if o.guardHas(stored.ID) {
		t.Fatal("страж остался")
	}
	// Повтор той же правки ставит пира целиком, вместе с сетями.
	f.SetDetail("Wireguard0", peerDetail())
	srv.respond = nil
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, stored.Peer, true); err != nil {
		t.Fatal(err)
	}
	if got, _ := srv.sent(); len(got) != 5 || !strings.Contains(got[3], `"preshared-key":"psk"`) || strings.TrimSpace(got[4]) != "["+peerCmd(`{"allow-ips":[{"address":"0.0.0.0","mask":"0"}],"keepalive-interval":{"interval":25},"key":"pk"}`)+"]" {
		t.Fatalf("повтор: %v", got[3:])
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
	if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
		if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
		if err := o.SyncPeer(context.Background(), confirmed(t, o, stored), stored, prev, true); err != nil {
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
