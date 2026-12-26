package managed

import (
	"context"
	"errors"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/managed/peerip"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// TestAddPeer_AllocatesTunnelIPWhenEmpty — пустой TunnelIP означает «выдать
// первый свободный адрес в подсети сервера». Раньше это делал адаптер MCP
// своей копией правила; теперь правило одно (peerip) и применяется здесь.
func TestAddPeer_AllocatesTunnelIPWhenEmpty(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	if err := store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard1", Address: "10.0.0.1", Mask: "255.255.255.0", ListenPort: 51820, Policy: "none",
		Peers: []storage.ManagedPeer{{PublicKey: testPeerPubKey, TunnelIP: "10.0.0.2/32", Description: "laptop", Enabled: true}},
	}); err != nil {
		t.Fatal(err)
	}
	peer, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "phone"})
	if err != nil {
		t.Fatal(err)
	}
	if peer.TunnelIP != "10.0.0.3/32" {
		t.Fatalf("allocated %q, want the first free address after the existing peer", peer.TunnelIP)
	}
	stored, _ := store.GetManagedServerByID("Wireguard1")
	if len(stored.Peers) != 2 || stored.Peers[1].TunnelIP != "10.0.0.3/32" {
		t.Fatalf("persisted peers = %+v", stored.Peers)
	}

	// An explicit address is still validated, not replaced.
	if _, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "x", TunnelIP: "not-a-cidr"}); err == nil {
		t.Fatal("an invalid explicit address must still be refused")
	}

	// A server whose address the allocator cannot use yields a typed error
	// the caller can turn into "ask the user", not a peer with no address.
	if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard6", Address: "fd00::1", Mask: "255.255.255.0", ListenPort: 51821, Policy: "none"}); err != nil {
		t.Fatal(err)
	}
	_, err = svc.AddPeer(context.Background(), "Wireguard6", AddPeerRequest{Description: "phone"})
	if !errors.Is(err, peerip.ErrNoFree) {
		t.Fatalf("err = %v, want peerip.ErrNoFree", err)
	}
}

// interleavedKeyGen — первая генерация ключей (она вне блокировки) успевает
// выполнить between: соседний запрос проходит целиком между началом добавления
// пира и его блокировкой.
type interleavedKeyGen struct {
	fakeKeyGen
	between func()
}

func (g *interleavedKeyGen) GenerateKeyPair(ctx context.Context) (string, string, error) {
	if f := g.between; f != nil {
		g.between = nil
		f()
	}
	return g.fakeKeyGen.GenerateKeyPair(ctx)
}

// Адрес выбирается и проверяется под блокировкой по записи, прочитанной под
// ней же: что записал сосед, пока ждали, учтено, и отказ — до команд роутеру.
func TestAddPeer_NeighbourBetweenStartAndLock(t *testing.T) {
	ctx := context.Background()
	add := func(ip string) func(*Service) error {
		return func(s *Service) error {
			_, err := s.AddPeer(ctx, "Wireguard1", AddPeerRequest{Description: "neighbour", TunnelIP: ip})
			return err
		}
	}
	for name, tc := range map[string]struct {
		between  func(*Service) error
		tunnelIP string
		want     string // "" — отказ
	}{
		"оба без адреса": {add(""), "", "10.0.0.3/32"},
		"адрес занят":    {add("10.0.0.2/32"), "10.0.0.2/32", ""},
		"подсеть сменилась, адрес свободный": {func(s *Service) error {
			return s.Update(ctx, "Wireguard1", UpdateServerRequest{Address: "10.8.0.1", Mask: "24", ListenPort: 51820})
		}, "", "10.8.0.2/32"},
		"подсеть сменилась, адрес задан": {func(s *Service) error {
			return s.Update(ctx, "Wireguard1", UpdateServerRequest{Address: "10.8.0.1", Mask: "24", ListenPort: 51820})
		}, "10.0.0.2/32", ""},
	} {
		t.Run(name, func(t *testing.T) {
			svc, store, _ := newCreateTestService(t)
			addTestServer(t, store, "10.0.0.1", "255.255.255.0")
			poster := svc.transport.(*recordingPoster)
			before := 0
			svc.keyGen = &interleavedKeyGen{between: func() {
				if err := tc.between(svc); err != nil {
					t.Errorf("соседний запрос: %v", err)
				}
				before = len(snapshotPosts(poster))
			}}
			peer, err := svc.AddPeer(ctx, "Wireguard1", AddPeerRequest{Description: "phone", TunnelIP: tc.tunnelIP})
			if tc.want == "" {
				if err == nil {
					t.Fatalf("добавлен с адресом %s", peer.TunnelIP)
				}
				if posts := snapshotPosts(poster)[before:]; len(posts) != 0 {
					t.Errorf("до отказа ушли команды: %v", posts)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if peer.TunnelIP != tc.want {
				t.Errorf("адрес %s, нужен %s", peer.TunnelIP, tc.want)
			}
		})
	}
}
