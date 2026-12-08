package awgoutbounds

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
)

type fakeAWGStore struct {
	tunnels []AWGTunnelInfo
	err     error
}

func (f *fakeAWGStore) List(context.Context) ([]AWGTunnelInfo, error) { return f.tunnels, f.err }

type fakeSystemStore struct {
	tunnels []SystemTunnelInfo
	err     error
}

func (f *fakeSystemStore) List(context.Context) ([]SystemTunnelInfo, error) { return f.tunnels, f.err }

type fakeServers []string

func (f fakeServers) ManagedServerInterfaceNames(context.Context) []string { return f }

// memSlot — 15-awg.json в памяти; writes считает записи.
type memSlot struct {
	data   []byte
	writes int
}

func (m *memSlot) Load() ([]byte, error) { return m.data, nil }
func (m *memSlot) Mutate(mut func(cur []byte, exists bool) ([]byte, error)) error {
	next, err := mut(m.data, m.data != nil)
	if err != nil || next == nil {
		return err
	}
	m.data = next
	m.writes++
	return nil
}

func newTestService(t *testing.T) (*ServiceImpl, *memSlot) {
	t.Helper()
	root := t.TempDir()
	if err := os.MkdirAll(filepath.Join(root, "nwg0"), 0o755); err != nil {
		t.Fatal(err)
	}
	slot := &memSlot{}
	s := NewService(Deps{
		AWGTunnels: &fakeAWGStore{tunnels: []AWGTunnelInfo{
			{ID: "a1", Name: "Office", BackendIface: "nwg0", DNS: "10.8.0.1, 1.0.0.1"},
			{ID: "a2", Name: "Home", BackendIface: "opkgtun1"},
		}},
		SystemTunnels: &fakeSystemStore{tunnels: []SystemTunnelInfo{
			{ID: "Wireguard0", InterfaceName: "nwg5", Description: "Native"},
			{ID: "Wireguard1", InterfaceName: "nwg6", Description: "AWGM server"},
			{ID: "Wireguard2", InterfaceName: "nwg7"},
			{ID: "Wireguard3", InterfaceName: "nwg8", Description: "Mine"},
		}},
		ManagedServers: fakeServers{"nwg8"},
		Slot:           slot,
	})
	s.sysClassNet = root
	return s, slot
}

func TestInterfaces_ManagedAndSystemWithLabels(t *testing.T) {
	s, _ := newTestService(t)
	got, err := s.Interfaces(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	want := []Interface{
		{Name: "nwg0", Label: "Office", Kind: "managed", Up: true},
		{Name: "opkgtun1", Label: "Home", Kind: "managed"},
		{Name: "nwg5", Label: "Native", Kind: "system"},
		{Name: "nwg7", Label: "Wireguard2", Kind: "system"},
	}
	if len(got) != len(want) {
		t.Fatalf("got %+v", got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Errorf("[%d] = %+v, want %+v", i, got[i], want[i])
		}
	}
}

// I2: сбой одного источника не опустошает список.
func TestInterfaces_SourceFailureKeepsOthers(t *testing.T) {
	s, _ := newTestService(t)
	s.deps.SystemTunnels = &fakeSystemStore{err: errors.New("ndms down")}
	got, err := s.Interfaces(context.Background())
	if err != nil || len(got) != 2 || got[0].Name != "nwg0" {
		t.Fatalf("системный источник упал: got %+v err %v", got, err)
	}
	s.deps.SystemTunnels = &fakeSystemStore{tunnels: []SystemTunnelInfo{{ID: "W0", InterfaceName: "nwg5"}}}
	s.deps.AWGTunnels = &fakeAWGStore{err: errors.New("store broken")}
	got, err = s.Interfaces(context.Background())
	if err != nil || len(got) != 1 || got[0].Name != "nwg5" {
		t.Fatalf("свой источник упал: got %+v err %v", got, err)
	}
	s.deps.SystemTunnels = &fakeSystemStore{err: errors.New("ndms down")}
	if _, err := s.Interfaces(context.Background()); err == nil {
		t.Fatal("оба источника упали — ждали ошибку")
	}
}

func TestCreate_DNSResolverFromTunnel(t *testing.T) {
	s, slot := newTestService(t)
	if err := s.Create(context.Background(), Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}); err != nil {
		t.Fatal(err)
	}
	f, _ := parseFile(slot.data)
	if srv := mustServer(t, f, "dns-nl"); srv.Server != "10.8.0.1" {
		t.Fatalf("server = %+v", srv)
	}
}

func TestCreate_RejectsNonAWGInterfaceAndTakenTag(t *testing.T) {
	s, slot := newTestService(t)
	if err := s.Create(context.Background(), Input{Tag: "x", BindInterface: "eth3"}); !errors.Is(err, ErrInvalid) {
		t.Fatalf("eth3: %v", err)
	}
	if err := s.Create(context.Background(), Input{Tag: "x", BindInterface: "nwg8"}); !errors.Is(err, ErrInvalid) {
		t.Fatalf("наш сервер: %v", err)
	}
	s.deps.TakenTags = func() map[string]bool { return map[string]bool{"vless": true} }
	if err := s.Create(context.Background(), Input{Tag: "vless", BindInterface: "nwg0"}); !errors.Is(err, ErrTagConflict) {
		t.Fatalf("занятый тег: %v", err)
	}
	if slot.writes != 0 {
		t.Fatalf("отказ записал файл: %d", slot.writes)
	}
}

func TestUpdate_RebindRefreshesResolver(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg5", DNSViaInterface: boolp(true)})
	if err := s.Update(ctx, "nl", Input{Tag: "nl", BindInterface: "nwg0"}); err != nil {
		t.Fatal(err)
	}
	f, _ := parseFile(slot.data)
	if srv := mustServer(t, f, "dns-nl"); srv.Server != "10.8.0.1" {
		t.Fatalf("server = %+v", srv)
	}
}

func TestUpdateDelete_RefusedWhileReferenced(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)})
	refs := map[string]bool{"nl": true}
	s.deps.Referenced = func([]string) (map[string]bool, error) { return refs, nil }
	before := slot.writes
	if err := s.Delete(ctx, "nl"); !errors.Is(err, ErrReferenced) {
		t.Fatalf("delete: %v", err)
	}
	if err := s.Update(ctx, "nl", Input{Tag: "nl2", BindInterface: "nwg0"}); !errors.Is(err, ErrReferenced) {
		t.Fatalf("rename: %v", err)
	}
	// Смена интерфейса тег не трогает — ссылки не мешают.
	if err := s.Update(ctx, "nl", Input{Tag: "nl", BindInterface: "nwg5"}); err != nil {
		t.Fatalf("rebind: %v", err)
	}
	// На dns-nl ссылается правило DNS — снять флажок нельзя.
	refs = map[string]bool{"dns-nl": true}
	if err := s.Update(ctx, "nl", Input{Tag: "nl", BindInterface: "nwg5", DNSViaInterface: boolp(false)}); !errors.Is(err, ErrReferenced) {
		t.Fatalf("dns off: %v", err)
	}
	if slot.writes != before+1 {
		t.Fatalf("writes = %d, want %d", slot.writes, before+1)
	}
	refs = map[string]bool{}
	if err := s.Delete(ctx, "nl"); err != nil {
		t.Fatalf("delete без ссылок: %v", err)
	}
	f, _ := parseFile(slot.data)
	if len(f.Outbounds) != 0 || len(f.DNS.Servers) != 0 {
		t.Fatalf("после удаления: %+v", f)
	}
}

func TestListTags_FromFile(t *testing.T) {
	s, _ := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)})
	_ = s.Create(ctx, Input{Tag: "nl-raw", BindInterface: "nwg0"})
	_ = s.Create(ctx, Input{Tag: "native", BindInterface: "nwg5"})
	got, err := s.ListTags(ctx)
	if err != nil {
		t.Fatal(err)
	}
	want := []TagInfo{
		{Tag: "nl", Label: "Office · nl", Kind: "managed", Iface: "nwg0", DNSViaInterface: true},
		{Tag: "nl-raw", Label: "Office · nl-raw", Kind: "managed", Iface: "nwg0"},
		{Tag: "native", Label: "Native", Kind: "system", Iface: "nwg5"},
	}
	if len(got) != len(want) {
		t.Fatalf("got %+v", got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Errorf("[%d] = %+v, want %+v", i, got[i], want[i])
		}
	}
	// Каталог недоступен — теги всё равно отдаются.
	s.deps.AWGTunnels = &fakeAWGStore{err: errors.New("x")}
	s.deps.SystemTunnels = &fakeSystemStore{err: errors.New("y")}
	got, err = s.ListTags(ctx)
	if err != nil || len(got) != 3 || got[0].Label != "nl" {
		t.Fatalf("без каталога: %+v %v", got, err)
	}
}

func TestOutboundsBoundTo(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0"})
	_ = s.Create(ctx, Input{Tag: "native", BindInterface: "nwg5"})
	got, err := s.OutboundsBoundTo("nwg0")
	if err != nil || len(got) != 1 || got[0] != "nl" {
		t.Fatalf("got %v %v", got, err)
	}
	slot.data = []byte("{broken")
	if _, err := s.OutboundsBoundTo("nwg0"); err == nil {
		t.Fatal("битый файл — ждали ошибку (fail-closed)")
	}
}
