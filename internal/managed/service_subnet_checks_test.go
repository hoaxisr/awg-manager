package managed

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func addTestServer(t *testing.T, store *storage.SettingsStore, address, mask string, peerIPs ...string) {
	t.Helper()
	sv := storage.ManagedServer{InterfaceName: "Wireguard1", Address: address, Mask: mask, ListenPort: 51820, Policy: "none"}
	for i, ip := range peerIPs {
		sv.Peers = append(sv.Peers, storage.ManagedPeer{PublicKey: fmt.Sprintf("PUB%d", i), TunnelIP: ip, Enabled: true})
	}
	if err := store.AddManagedServer(sv); err != nil {
		t.Fatal(err)
	}
}

// F1037: свободный адрес — в подсети сервера по её маске, а не в /24 вокруг
// его адреса.
func TestAddPeer_AllocatesInsideServerMask(t *testing.T) {
	first253 := make([]string, 0, 253)
	for n := 2; n < 256; n++ {
		first253 = append(first253, fmt.Sprintf("10.7.0.%d/32", n))
	}
	for _, tc := range []struct {
		name, address, mask string
		peers               []string
		want                string // "" — адресов нет
	}{
		{"/28 не с начала октета", "10.7.0.17", "255.255.255.240", nil, "10.7.0.18/32"},
		{"/30 занята", "10.7.0.17", "255.255.255.252", []string{"10.7.0.18/32"}, ""},
		{"/16 за пределами октета", "10.7.0.1", "255.255.0.0", first253, "10.7.1.0/32"},
		{"маска числом", "10.7.0.17", "28", nil, "10.7.0.18/32"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, store, _ := newCreateTestService(t)
			addTestServer(t, store, tc.address, tc.mask, tc.peers...)
			peer, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "phone"})
			if tc.want == "" {
				if err == nil {
					t.Fatalf("выдан %s", peer.TunnelIP)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if peer.TunnelIP != tc.want {
				t.Errorf("выдан %s, нужен %s", peer.TunnelIP, tc.want)
			}
		})
	}
}

// Адрес сервера не разобрался — проверить адрес пира не с чем: отказ без
// команд на роутер.
func TestAddPeer_UnparsableServerAddressRefuses(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	addTestServer(t, store, "мусор", "255.255.255.0")
	if _, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{TunnelIP: "10.7.0.2/32"}); err == nil {
		t.Fatal("пир добавлен без проверки подсети")
	}
	if posts := svc.transport.(*recordingPoster).posts; len(posts) != 0 {
		t.Errorf("до отказа ушли команды: %v", posts)
	}
}

// Смена подсети при пирах вне новой: отказ с их числом до команд на роутер.
func TestUpdate_SubnetChangeKeepsPeersInside(t *testing.T) {
	for _, tc := range []struct {
		name, address, mask string
		peers               []string
		wantErr             string // "" — правка проходит
	}{
		{"другая подсеть", "10.8.0.1", "24", []string{"10.7.0.2/32", "10.7.0.3/32"}, "клиентов: 2"},
		{"маска уже", "10.7.0.1", "28", []string{"10.7.0.2/32", "10.7.0.99/32"}, "клиентов: 1"},
		{"адрес сервера занят клиентом", "10.7.0.2", "24", []string{"10.7.0.2/32"}, "клиентов: 1"},
		{"все внутри", "10.7.0.1", "16", []string{"10.7.0.2/32", "10.7.0.99/32"}, ""},
		{"пиров нет", "10.8.0.1", "24", nil, ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, store, _ := newCreateTestService(t)
			addTestServer(t, store, "10.7.0.1", "255.255.255.0", tc.peers...)
			err := svc.Update(context.Background(), "Wireguard1", UpdateServerRequest{Address: tc.address, Mask: tc.mask, ListenPort: 51820})
			posts := svc.transport.(*recordingPoster).posts
			sv, _ := store.GetManagedServerByID("Wireguard1")
			if tc.wantErr == "" {
				if err != nil || sv.Address != tc.address {
					t.Fatalf("err=%v, адрес %s", err, sv.Address)
				}
				return
			}
			if err == nil || !strings.Contains(err.Error(), tc.wantErr) {
				t.Fatalf("err=%v, нужно %q", err, tc.wantErr)
			}
			if len(posts) != 0 || sv.Address != "10.7.0.1" {
				t.Errorf("до отказа ушли команды %v, адрес %s", posts, sv.Address)
			}
		})
	}
}

// Уже разъехавшийся сервер (подсеть сменили прежней версией) остаётся
// правимым: подсеть не меняется — пиры ни при чём.
func TestUpdate_StrayPeersDoNotBlockOtherFields(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	addTestServer(t, store, "10.8.0.1", "255.255.255.0", "10.7.0.2/32")
	if err := svc.Update(context.Background(), "Wireguard1", UpdateServerRequest{Address: "10.8.0.1", Mask: "24", ListenPort: 51821}); err != nil {
		t.Fatal(err)
	}
}

// Порт занят чужим WireGuard — системным сервером (поднятым или нет) или
// туннелем nativewg: отказ до команд, с именем занявшего.
func TestCreate_PortTakenOnRouter(t *testing.T) {
	const port = 51830
	for name, seed := range map[string]func(*stateAwareGetter){
		"порт в работе": func(g *stateAwareGetter) {
			g.foreign = map[string]string{"Wireguard7": `{"id":"Wireguard7","type":"Wireguard","description":"Дача","wireguard":{"listen-port":51830}}`}
		},
		"порт в настройках": func(g *stateAwareGetter) {
			g.foreign = map[string]string{"Wireguard7": `{"id":"Wireguard7","type":"Wireguard","description":"Дача"}`}
			g.foreignRC = map[string]string{"Wireguard7": `{"wireguard":{"listen-port":{"port":51830}}}`}
		},
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, getter := newCreateTestService(t)
			seed(getter)
			_, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.9.0.1", Mask: "24", ListenPort: port})
			if err == nil || !strings.Contains(err.Error(), "listen-port 51830") || !strings.Contains(err.Error(), "Дача") {
				t.Fatalf("err = %v", err)
			}
			if posts := svc.transport.(*recordingPoster).posts; len(posts) != 0 || len(store.GetManagedServers()) != 0 {
				t.Errorf("до отказа ушли команды: %v", posts)
			}
		})
	}
}

// Порты роутера не прочитались — отказ, а не пропуск проверки (как F573).
func TestCreate_PortsUnreadableRefuses(t *testing.T) {
	svc, _, getter := newCreateTestService(t)
	down := errors.New("rci down")
	getter.rcHook = func() error { return down }
	if _, err := svc.Create(context.Background(), CreateServerRequest{Address: "10.9.0.1", Mask: "24", ListenPort: 51830}); !errors.Is(err, down) {
		t.Fatalf("err = %v, нужен отказ чтения", err)
	}
	if posts := svc.transport.(*recordingPoster).posts; len(posts) != 0 {
		t.Errorf("до отказа ушли команды: %v", posts)
	}
}

// Сервер уже делит порт с чужим интерфейсом (тот выключен): менять остальное
// можно, а перейти на другой занятый порт — нет.
func TestUpdate_AlreadySharedPortDoesNotBlock(t *testing.T) {
	svc, store, getter := newCreateTestService(t)
	addTestServer(t, store, "10.7.0.1", "255.255.255.0")
	getter.foreign = map[string]string{
		"Wireguard7": `{"id":"Wireguard7","type":"Wireguard"}`,
		"Wireguard8": `{"id":"Wireguard8","type":"Wireguard"}`,
	}
	getter.foreignRC = map[string]string{
		"Wireguard1": `{"wireguard":{"listen-port":{"port":51820}}}`,
		"Wireguard7": `{"wireguard":{"listen-port":{"port":51820}}}`,
		"Wireguard8": `{"wireguard":{"listen-port":{"port":51830}}}`,
	}
	req := UpdateServerRequest{Address: "10.7.0.1", Mask: "24", ListenPort: 51820}
	if err := svc.Update(context.Background(), "Wireguard1", req); err != nil {
		t.Errorf("прежний порт: %v", err)
	}
	req.ListenPort = 51830
	if err := svc.Update(context.Background(), "Wireguard1", req); err == nil || !strings.Contains(err.Error(), "Wireguard8") {
		t.Errorf("занятый порт: err = %v", err)
	}
}

// Свой порт правке не мешает, даже если роутер его показывает.
func TestUpdate_OwnPortOnRouterIsNotConflict(t *testing.T) {
	svc, store, getter := newCreateTestService(t)
	addTestServer(t, store, "10.7.0.1", "255.255.255.0")
	getter.foreignRC = map[string]string{"Wireguard1": `{"wireguard":{"listen-port":{"port":51820}}}`}
	desc := "Новое имя"
	if err := svc.Update(context.Background(), "Wireguard1", UpdateServerRequest{Address: "10.7.0.1", Mask: "24", ListenPort: 51820, Description: &desc}); err != nil {
		t.Fatal(err)
	}
}

// Смена подсети и добавление пира идут по одному: иначе пир, добавленный между
// проверкой адресов и записью новой подсети, остался бы в прежней.
func TestSubnetChangeAndAddPeerShareLock(t *testing.T) {
	for name, act := range map[string]func(*Service) error{
		"смена подсети": func(s *Service) error {
			return s.Update(context.Background(), "Wireguard1", UpdateServerRequest{Address: "10.8.0.1", Mask: "24", ListenPort: 51820})
		},
		"добавление пира": func(s *Service) error {
			_, err := s.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "phone"})
			return err
		},
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, _ := newCreateTestService(t)
			addTestServer(t, store, "10.7.0.1", "255.255.255.0")
			poster := svc.transport.(*recordingPoster)
			apply, seen := poster.onPost, 0
			poster.onPost = func(m map[string]interface{}) {
				seen++
				if !svc.PeerSubnetsLocked() {
					t.Errorf("команда без блокировки: %v", m)
				}
				apply(m)
			}
			if err := act(svc); err != nil {
				t.Fatal(err)
			}
			if seen == 0 {
				t.Fatal("команд не было")
			}
		})
	}
}

// downWireguard — ответ `show interface` о выключенном сервере: адреса и маски
// в нём нет (стенд 5.2), они только в конфигурации (downWireguardRC).
const (
	downWireguard   = `{"id":"Wireguard7","interface-name":"Wireguard7","type":"Wireguard","description":"Дача","state":"down","link":"down"}`
	downWireguardRC = `{"ip":{"address":{"address":"172.16.6.1","mask":"255.255.255.0"}},"wireguard":{"listen-port":{"port":51999}}}`
)

// Выключенный интерфейс занимает свою подсеть: включат его — сети столкнутся.
func TestDisabledInterfaceOccupiesSubnet(t *testing.T) {
	svc, store, getter := newCreateTestService(t)
	getter.foreign = map[string]string{"Wireguard7": downWireguard}
	getter.foreignRC = map[string]string{"Wireguard7": downWireguardRC,
		// Адрес по DHCP — не статический: чтение прочих записей он не ломает.
		"GigabitEthernet1": `{"ip":{"address":"dhcp"}}`}
	_, err := svc.Create(context.Background(), CreateServerRequest{Address: "172.16.6.129", Mask: "25", ListenPort: 51830})
	if err == nil || !strings.Contains(err.Error(), "Дача") {
		t.Fatalf("err = %v, нужен отказ по подсети выключенного интерфейса", err)
	}
	if posts := svc.transport.(*recordingPoster).posts; len(posts) != 0 || len(store.GetManagedServers()) != 0 {
		t.Errorf("до отказа ушли команды: %v", posts)
	}
	occ, err := svc.OccupiedSubnets(context.Background(), PeerRef{})
	if err != nil {
		t.Fatal(err)
	}
	if got := labels(occ)["172.16.6.0/24"]; got != "интерфейс Дача" {
		t.Errorf("сеть за клиентом не увидит подсеть выключенного интерфейса: %v", labels(occ))
	}
}

// Выбранный у сервера сегмент выключили (гостевая сеть): он не становится
// неизвестным, и правка сервера проходит.
func TestDisabledLANSegmentStaysKnown(t *testing.T) {
	svc, _, getter := newCreateTestService(t)
	getter.foreign = map[string]string{"Bridge1": `{"id":"Bridge1","type":"Bridge","description":"Guest","state":"down"}`}
	getter.foreignRC = map[string]string{"Bridge1": `{"ip":{"address":{"address":"10.1.30.1","mask":"255.255.255.0"}}}`}
	segs, err := svc.ListLANSegments(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(segs) != 1 || segs[0].Subnet != "10.1.30.0/24" {
		t.Errorf("сегменты: %+v", segs)
	}
}

// Сосед с той же подсетью и портом выключен: правка сервера, чьи подсеть и
// порт не меняются, и его восстановление проходят. Работающий сосед
// восстановлению мешает.
func TestDisabledTwinDoesNotBlockServer(t *testing.T) {
	const (
		down = `{"id":"Bridge7","type":"Bridge","description":"Guest","state":"down"}`
		up   = `{"id":"Bridge7","type":"Bridge","description":"Guest","state":"up","address":"10.7.0.1","mask":"255.255.255.0"}`
		rc   = `{"ip":{"address":{"address":"10.7.0.1","mask":"255.255.255.0"}}}`
	)
	sv := storage.ManagedServer{InterfaceName: "Wireguard1", Address: "10.7.0.1", Mask: "255.255.255.0", ListenPort: 51820,
		PrivateKey: validPrivateKey(3), Policy: "none", ASC: ascDisabled,
		Peers: []storage.ManagedPeer{{PublicKey: validPeerKey(4), TunnelIP: "10.7.0.2/32", Enabled: true}}}
	twin := func(g *stateAwareGetter, bridge string) {
		g.foreign = map[string]string{"Bridge7": bridge}
		g.foreignRC = map[string]string{"Bridge7": rc}
	}

	warned := func(t *testing.T, o RestoreOutcome, want string) {
		t.Helper()
		if !strings.Contains(o.Warning, want) || !strings.Contains(o.Warning, "включить их вместе с сервером роутер не даст") {
			t.Errorf("предупреждение: %q", o.Warning)
		}
	}

	t.Run("правка имени", func(t *testing.T) {
		svc, store, getter := newCreateTestService(t)
		addTestServer(t, store, "10.7.0.1", "255.255.255.0")
		twin(getter, down)
		name := "Дом"
		req := UpdateServerRequest{Address: "10.7.0.1", Mask: "24", ListenPort: 51820, Description: &name}
		if err := svc.Update(context.Background(), "Wireguard1", req); err != nil {
			t.Fatal(err)
		}
		if got, _ := store.GetManagedServerByID("Wireguard1"); got.Description != name {
			t.Errorf("имя %q", got.Description)
		}
		req.Mask = "25" // подсеть меняется — сосед мешает
		if err := svc.Update(context.Background(), "Wireguard1", req); err == nil || !strings.Contains(err.Error(), "Guest") {
			t.Errorf("смена маски: err = %v", err)
		}
	})
	for _, tc := range []struct{ name, bridge, want string }{
		{"импорт, сосед выключен", down, "created"},
		{"импорт, сосед работает", up, "conflict"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, store, getter := newCreateTestService(t)
			twin(getter, tc.bridge)
			out := svc.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{})
			if len(out) != 1 || out[0].Action != tc.want {
				t.Fatalf("outcomes: %+v", out)
			}
			if _, ok := store.GetManagedServerByID("Wireguard1"); ok != (tc.want == "created") {
				t.Errorf("запись: %v", ok)
			}
			if tc.want == "created" {
				warned(t, out[0], ": «Guest» (Bridge7) — 10.7.0.0/24.")
			}
		})
	}
	t.Run("соседа нет", func(t *testing.T) {
		svc, _, getter := newCreateTestService(t)
		twin(getter, down)
		getter.foreignRC = map[string]string{"Bridge7": `{"ip":{"address":{"address":"10.8.0.1","mask":"255.255.255.0"}}}`}
		out := svc.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{})
		if len(out) != 1 || out[0].Action != "created" || out[0].Warning != "" {
			t.Fatalf("outcomes: %+v", out)
		}
	})
	t.Run("восстановление", func(t *testing.T) {
		live := map[string]restoreLiveEntry{"Wireguard8": {Present: true, List: `{"id":"Wireguard8","type":"Wireguard","state":"down"}`,
			RC: `{"ip":{"address":{"address":"10.7.0.1","mask":"255.255.255.0"}},"wireguard":{"listen-port":{"port":51821}}}`}}
		s, _, _, _, _ := newDriftService(t, live, sv)
		drift, err := s.Drift(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if out := s.RestoreDrift(context.Background(), drift, RestoreOptions{}); len(out) != 1 || out[0].Action != "created" {
			t.Fatalf("outcomes: %+v", out)
		} else {
			warned(t, out[0], ": Wireguard8 — 10.7.0.0/24.")
		}
	})
	// Порт выключенного роутер считает занятым (стенд, KeeneticOS 5.2).
	for name, restore := range map[string]func(*testing.T, *Service) []RestoreOutcome{
		"импорт": func(_ *testing.T, s *Service) []RestoreOutcome {
			return s.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{})
		},
		"восстановление": func(t *testing.T, s *Service) []RestoreOutcome {
			if err := s.settings.AddManagedServer(sv); err != nil {
				t.Fatal(err)
			}
			return s.RestoreDrift(context.Background(), []ManagedServerExport{sv}, RestoreOptions{})
		},
	} {
		t.Run("порт выключенного соседа, "+name, func(t *testing.T) {
			s, _, _, poster, _ := newDriftService(t, map[string]restoreLiveEntry{"Wireguard6": {Present: true,
				List: `{"id":"Wireguard6","type":"Wireguard","description":"Дача","state":"down","conf":"disabled","wireguard":{"listen-port":51820}}`,
				RC:   `{"wireguard":{"listen-port":{"port":51820}}}`}})
			out := restore(t, s)
			if len(out) != 1 || out[0].Action != "conflict" || !strings.Contains(strings.Join(out[0].Conflicts, " "), "listen-port 51820 уже используется: интерфейс «Дача» (Wireguard6)") {
				t.Fatalf("outcomes: %+v", out)
			}
			if len(poster.posts) != 0 {
				t.Errorf("до отказа ушли команды: %v", poster.posts)
			}
		})
	}
	// Себе сервер не сосед — и работающий, и выключенный.
	pub := mustDerivePublicKey(t, sv.PrivateKey)
	for name, entry := range map[string]string{
		"работает": `{"id":"Wireguard1","type":"Wireguard","state":"up","address":"10.7.0.1","mask":"255.255.255.0","wireguard":{"public-key":"` + pub + `"}}`,
		"выключен": `{"id":"Wireguard1","type":"Wireguard","state":"down","wireguard":{"public-key":"` + pub + `"}}`,
	} {
		t.Run("импорт на живой сервер без записи, "+name, func(t *testing.T) {
			live := map[string]restoreLiveEntry{"Wireguard1": {Present: true, List: entry, PublicKey: pub,
				RC: `{"ip":{"address":{"address":"10.7.0.1","mask":"255.255.255.0"}},"wireguard":{"listen-port":{"port":51820},"asc":{"jc":"0"}}}`}}
			s, store, _, _, _ := newDriftService(t, live)
			if out := s.Restore(context.Background(), []ManagedServerExport{sv}, RestoreOptions{}); len(out) != 1 || out[0].Action != "created" || out[0].Warning != "" {
				t.Fatalf("outcomes: %+v", out)
			}
			if _, ok := store.GetManagedServerByID("Wireguard1"); !ok {
				t.Error("сервер не записан")
			}
		})
	}
}

// Сети пира, с которыми пересекается выключенный интерфейс: правке остального
// и восстановлению он не помеха, новой сети — помеха.
func TestDisabledTwinDoesNotBlockPeerSubnets(t *testing.T) {
	disable := func(t *testing.T, fg *query.FakeGetter) {
		raw, err := fg.GetRaw(context.Background(), "/show/interface/")
		if err != nil {
			t.Fatal(err)
		}
		fg.SetJSON("/show/interface/", strings.TrimSuffix(strings.TrimSpace(string(raw)), "}")+`,"Bridge7":{"id":"Bridge7","type":"Bridge","description":"Склад","state":"down"}}`)
		fg.SetRC("Bridge7", `{"ip":{"address":{"address":"192.168.90.1","mask":"255.255.255.0"}}}`)
	}
	t.Run("правка", func(t *testing.T) {
		svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
		sim := newSimRouter(t, fg, poster, `[]`)
		sim.seed("Wireguard1", "PEER1", "10.66.66.2/32", "192.168.90.0/24")
		if err := store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
			sv.Peers = []storage.ManagedPeer{{PublicKey: "PEER1", Description: "дача", TunnelIP: "10.66.66.2/32", Enabled: true, RemoteSubnets: []string{"192.168.90.0/24"}}}
			return nil
		}); err != nil {
			t.Fatal(err)
		}
		disable(t, fg)
		if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "дом", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.90.0/24"}}); err != nil {
			t.Fatal(err)
		}
		if _, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "новый", RemoteSubnets: []string{"192.168.90.128/25"}}); err == nil {
			t.Error("новая сеть поверх занятой принята")
		}
	})
	t.Run("восстановление", func(t *testing.T) {
		svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
		newSimRouter(t, fg, poster, `[]`)
		disable(t, fg)
		driftServerWithSubnetPeer(t, store)
		restoreDrift(t, svc)
		if sv, _ := store.GetManagedServerByID("Wireguard5"); len(sv.Peers[0].RemoteSubnets) != 1 {
			t.Errorf("сеть за клиентом потеряна: %+v", sv.Peers)
		}
	})
}
