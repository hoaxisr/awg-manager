package awgoutbounds

import (
	"context"
	"errors"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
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

// memSlot — 15-awg.json в памяти; writes считает записи, check — проверка
// merged-конфига (nil — всё валидно).
type memSlot struct {
	data   []byte
	writes int
	check  func(candidate []byte) string
	alone  func(candidate []byte) string // проверка одного файла; nil — валиден
}

func (m *memSlot) Load() ([]byte, error) { return m.data, nil }
func (m *memSlot) CheckAlone(candidate []byte) (string, error) {
	if m.alone == nil {
		return "", nil
	}
	return m.alone(candidate), nil
}
func (m *memSlot) Check(candidate []byte) (string, error) {
	if m.check == nil {
		return "", nil
	}
	return m.check(candidate), nil
}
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
	s.deps.TakenTags = func() (TakenTags, error) {
		return TakenTags{Outbounds: map[string]bool{"vless": true}}, nil
	}
	if err := s.Create(context.Background(), Input{Tag: "vless", BindInterface: "nwg0"}); !errors.Is(err, ErrTagConflict) {
		t.Fatalf("занятый тег: %v", err)
	}
	if slot.writes != 0 {
		t.Fatalf("отказ записал файл: %d", slot.writes)
	}
}

// I2: dns-<tag> не должен совпасть с DNS-сервером другого слота; сбой сбора
// тегов — отказ, а не «свободно».
func TestCreate_DNSServerTagConflict(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	s.deps.TakenTags = func() (TakenTags, error) {
		return TakenTags{DNSServers: map[string]bool{"dns-nl": true}}, nil
	}
	if err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}); !errors.Is(err, ErrTagConflict) {
		t.Fatalf("dns-nl занят: %v", err)
	}
	if err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0"}); err != nil {
		t.Fatalf("без DNS сервер не создаётся: %v", err)
	}
	if err := s.Update(ctx, "nl", Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}); !errors.Is(err, ErrTagConflict) {
		t.Fatalf("включение DNS: %v", err)
	}
	s.deps.TakenTags = func() (TakenTags, error) { return TakenTags{}, errors.New("disk") }
	if err := s.Create(ctx, Input{Tag: "de", BindInterface: "nwg5"}); err == nil || errors.Is(err, ErrTagConflict) {
		t.Fatalf("сбой сбора тегов: %v", err)
	}
	if slot.writes != 1 {
		t.Fatalf("writes = %d", slot.writes)
	}
}

// I1: кандидат проверяется merged-проверкой до записи; отказ — файл не тронут.
// Merged-конфиг, битый и без нашей правки, запись не запирает.
func TestCreate_MergedCheck(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	var checked []string
	slot.check = func(c []byte) string {
		checked = append(checked, string(c))
		if strings.Contains(string(c), `"nl"`) {
			return "outbound[0]: unknown interface"
		}
		return ""
	}
	err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0"})
	if !errors.Is(err, ErrInvalid) || slot.writes != 0 || slot.data != nil {
		t.Fatalf("err=%v writes=%d data=%s", err, slot.writes, slot.data)
	}
	if len(checked) == 0 || !strings.Contains(checked[0], `"nl"`) {
		t.Fatalf("проверялся не кандидат: %v", checked)
	}
	// Пустой файл и без нас не проходит — чужая поломка, пишем.
	slot.check = func(c []byte) string {
		return "dangling rule in 90-user"
	}
	if err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0"}); err != nil || slot.writes != 1 {
		t.Fatalf("уже битый merged: err=%v writes=%d", err, slot.writes)
	}
}

// O1: merged битый и без нашей правки — запись идёт, только если сам файл
// проходит проверку отдельно и его теги не заняты другими слотами.
func TestCreate_BrokenBaseChecksOwnFile(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	slot.check = func([]byte) string { return "dangling rule in 90-user" }
	var alone []string
	slot.alone = func(c []byte) string {
		alone = append(alone, string(c))
		if strings.Contains(string(c), `"bad"`) {
			return "outbound[0]: bad"
		}
		return ""
	}
	if err := s.Create(ctx, Input{Tag: "bad", BindInterface: "nwg0"}); !errors.Is(err, ErrInvalid) || slot.writes != 0 {
		t.Fatalf("свой файл невалиден: err=%v writes=%d", err, slot.writes)
	}
	if len(alone) == 0 || !strings.Contains(alone[0], `"bad"`) {
		t.Fatalf("отдельно проверялся не кандидат: %v", alone)
	}
	if err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}); err != nil || slot.writes != 1 {
		t.Fatalf("свой файл валиден: err=%v writes=%d", err, slot.writes)
	}
	// Тег, уже лежащий в файле, занят другим слотом — отказ и для правки
	// соседнего выхода.
	s.deps.TakenTags = func() (TakenTags, error) {
		return TakenTags{Outbounds: map[string]bool{}, DNSServers: map[string]bool{"dns-nl": true}}, nil
	}
	if err := s.Create(ctx, Input{Tag: "de", BindInterface: "nwg5"}); !errors.Is(err, ErrTagConflict) || slot.writes != 1 {
		t.Fatalf("конфликт тега файла: err=%v writes=%d", err, slot.writes)
	}
}

// Файл поменялся между расчётом кандидата и записью — отказ без записи.
func TestMutate_ConcurrentChangeRefused(t *testing.T) {
	s, slot := newTestService(t)
	slot.check = func([]byte) string {
		slot.data = []byte(`{"outbounds":[],"dns":{"servers":[]}}`)
		return ""
	}
	if err := s.Create(context.Background(), Input{Tag: "nl", BindInterface: "nwg0"}); err == nil {
		t.Fatal("ждали отказ")
	}
	if slot.writes != 0 {
		t.Fatalf("writes = %d", slot.writes)
	}
}

// D2: один AWG-выход на интерфейс.
func TestCreateUpdate_OneOutboundPerInterface(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	if err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0"}); err != nil {
		t.Fatal(err)
	}
	if err := s.Create(ctx, Input{Tag: "nl2", BindInterface: "nwg0"}); !errors.Is(err, ErrIfaceTaken) {
		t.Fatalf("второй на nwg0: %v", err)
	}
	if err := s.Create(ctx, Input{Tag: "de", BindInterface: "nwg5"}); err != nil {
		t.Fatal(err)
	}
	if err := s.Update(ctx, "de", Input{Tag: "de", BindInterface: "nwg0"}); !errors.Is(err, ErrIfaceTaken) {
		t.Fatalf("перенос на занятый: %v", err)
	}
	if err := s.Update(ctx, "nl", Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}); err != nil {
		t.Fatalf("правка своего: %v", err)
	}
	if slot.writes != 3 {
		t.Fatalf("writes = %d", slot.writes)
	}
}

// I3: каталог не ответил, интерфейс тот же — сервер dns-<tag> остаётся прежним,
// а не 1.1.1.1.
func TestUpdate_CatalogFailureKeepsServer(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	if err := s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}); err != nil {
		t.Fatal(err)
	}
	s.deps.AWGTunnels = &fakeAWGStore{err: errors.New("store broken")}
	if err := s.Update(ctx, "nl", Input{Tag: "nl2", BindInterface: "nwg0"}); err != nil {
		t.Fatal(err)
	}
	f, _ := parseFile(slot.data)
	if srv := mustServer(t, f, "dns-nl2"); srv.Server != "10.8.0.1" {
		t.Fatalf("server = %+v", srv)
	}
}

// D3: смена DNS туннеля правит только server у dns-<tag> выходов на его
// интерфейсе; нечего менять — без записи. R2: DNS берётся из стора в момент
// синхронизации (под mu), а не из снимка вызывающего — две правки подряд не
// инвертируются.
func TestSyncTunnelDNS(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)})
	_ = s.Create(ctx, Input{Tag: "native", BindInterface: "nwg5", DNSViaInterface: boolp(true)})
	store := s.deps.AWGTunnels.(*fakeAWGStore)
	setDNS := func(dns string) { store.tunnels[0].DNS = dns }
	before := slot.writes
	setDNS("fd00::1, 9.9.9.9")
	if err := s.SyncTunnelDNS(ctx, "a1"); err != nil {
		t.Fatal(err)
	}
	f, _ := parseFile(slot.data)
	if srv := mustServer(t, f, "dns-nl"); srv.Server != "9.9.9.9" || srv.Detour != "nl" {
		t.Fatalf("dns-nl = %+v", srv)
	}
	if srv := mustServer(t, f, "dns-native"); srv.Server != "1.1.1.1" {
		t.Fatalf("чужой интерфейс тронут: %+v", srv)
	}
	if slot.writes != before+1 {
		t.Fatalf("writes = %d", slot.writes)
	}
	if err := s.SyncTunnelDNS(ctx, "a1"); err != nil || slot.writes != before+1 {
		t.Fatalf("повтор: err=%v writes=%d", err, slot.writes)
	}
	// Туннеля нет (удалён) — ничего не делается.
	if err := s.SyncTunnelDNS(ctx, "gone"); err != nil || slot.writes != before+1 {
		t.Fatalf("нет туннеля: err=%v writes=%d", err, slot.writes)
	}
	// DNS снят у туннеля — резервный адрес.
	setDNS("")
	if err := s.SyncTunnelDNS(ctx, "a1"); err != nil {
		t.Fatal(err)
	}
	f, _ = parseFile(slot.data)
	if srv := mustServer(t, f, "dns-nl"); srv.Server != "1.1.1.1" {
		t.Fatalf("dns-nl = %+v", srv)
	}
	// Проверка merged отказала — файл не тронут.
	slot.check = func(c []byte) string {
		if strings.Contains(string(c), "8.8.8.8") {
			return "bad"
		}
		return ""
	}
	w := slot.writes
	setDNS("8.8.8.8")
	if err := s.SyncTunnelDNS(ctx, "a1"); !errors.Is(err, ErrInvalid) || slot.writes != w {
		t.Fatalf("err=%v writes=%d", err, slot.writes)
	}
	// Стор не прочитан — ошибка, файл не тронут.
	slot.check = nil
	store.err = errors.New("disk")
	if err := s.SyncTunnelDNS(ctx, "a1"); err == nil || slot.writes != w {
		t.Fatalf("сбой стора: err=%v writes=%d", err, slot.writes)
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
	// Удаление выхода снимает и dns-nl — ссылка на сервер его запирает.
	if err := s.Delete(ctx, "nl"); !errors.Is(err, ErrReferenced) {
		t.Fatalf("delete при ссылке на dns-nl: %v", err)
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
	s, slot := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)})
	_ = s.Create(ctx, Input{Tag: "native", BindInterface: "nwg5"})
	// Два выхода на одном интерфейсе CRUD не создаст (D2), но их может
	// оставить миграция старого файла.
	f, _ := parseFile(slot.data)
	f.Outbounds = slices.Insert(f.Outbounds, 1, outbound{Type: "direct", Tag: "nl-raw", BindInterface: "nwg0"})
	slot.data, _ = f.marshal()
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

func TestOutboundDNS(t *testing.T) {
	s, slot := newTestService(t)
	ctx := context.Background()
	_ = s.Create(ctx, Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)})
	_ = s.Create(ctx, Input{Tag: "native", BindInterface: "nwg5"})
	got, err := s.OutboundDNS()
	if want := (map[string]string{"nl": "dns-nl", "native": ""}); err != nil || !maps.Equal(got, want) {
		t.Fatalf("got %v %v, want %v", got, err, want)
	}
	slot.data = []byte("{broken")
	if _, err := s.OutboundDNS(); err == nil {
		t.Fatal("битый файл — ждали ошибку")
	}
}
