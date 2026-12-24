package managed

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// W2-P6 (#713): ACL LAN-сегментов managed-сервера пропускает трафик из сетей
// за клиентом в выбранные сегменты. Сегменты харнесса: Bridge0 192.168.1.0/24,
// Bridge1 10.1.30.0/24.

const (
	acl1      = "access-list AWGM_Wireguard1 permit ip "
	acl1Off   = "no access-list AWGM_Wireguard1 permit ip "
	net77     = "192.168.77.0 255.255.255.0 "
	net78     = "192.168.78.0 255.255.255.0 "
	segBr0    = "192.168.1.0 255.255.255.0"
	segBr1    = "10.1.30.0 255.255.255.0"
	aclRebind = "no interface Wireguard1 ip access-group AWGM_Wireguard1 in"
)

func setLANSegments(t *testing.T, store *storage.SettingsStore, iface string, segs ...string) {
	t.Helper()
	if err := store.UpdateManagedServer(iface, func(sv *storage.ManagedServer) error {
		sv.LANSegments = segs
		return nil
	}); err != nil {
		t.Fatal(err)
	}
}

// bindLANACL — список AWGM_<iface> есть в running-config и привязан:
// точечная правка. Без него правка сетей идёт полной пересборкой.
func bindLANACL(fg *query.FakeGetter, iface string) {
	setRunningConfig(fg, "access-list AWGM_"+iface, "    permit ip 10.66.66.0 255.255.255.0 "+segBr0, "!",
		"interface "+iface, "    ip access-group AWGM_"+iface+" in", "!")
}

// setListPublicKey кладёт публичный ключ сервера в его запись списка
// интерфейсов: runtime сервера читается из снимка списка (F546).
func setListPublicKey(t *testing.T, fg *query.FakeGetter, iface, pub string) {
	t.Helper()
	raw, err := fg.GetRaw(context.Background(), "/show/interface/")
	if err != nil {
		t.Fatal(err)
	}
	var list map[string]map[string]any
	if err := json.Unmarshal(raw, &list); err != nil {
		t.Fatal(err)
	}
	list[iface]["wireguard"] = map[string]any{"public-key": pub}
	b, _ := json.Marshal(list)
	fg.SetJSON("/show/interface/", string(b))
}

func setRunningConfig(fg *query.FakeGetter, lines ...string) {
	b, _ := json.Marshal(map[string]any{"message": lines})
	fg.SetJSON("/show/running-config", string(b))
}

// aclParses — parse-строки ACL в порядке отправки.
func aclParses(p *recordingPoster) []string {
	var out []string
	for _, s := range parseStrings(p) {
		if strings.Contains(s, "access-list") || strings.Contains(s, "access-group") {
			out = append(out, s)
		}
	}
	return out
}

func failParse(sub string) func(map[string]interface{}) error {
	return func(m map[string]interface{}) error {
		if s, ok := m["parse"].(string); ok && strings.Contains(s, sub) {
			return errors.New("acl refused")
		}
		return nil
	}
}

func TestResolveLANSegmentsPlan_IncludesPeerSubnets(t *testing.T) {
	bridges := []query.LANBridge{
		{Name: "Bridge0", Address: "192.168.1.1", Mask: "255.255.255.0"},
		{Name: "Bridge1", Address: "10.1.30.1", Mask: "255.255.255.0"},
	}
	plan, err := resolveLANSegmentsPlan("10.66.66.1", "255.255.255.0", []string{"192.168.77.0/24", "172.16.0.0/16"}, []string{"Bridge0", "Bridge1"}, bridges)
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, r := range plan {
		got = append(got, strings.Join([]string{r.srcSub, r.srcMask, r.dstSub, r.dstMask}, " "))
	}
	want := []string{
		"10.66.66.0 255.255.255.0 192.168.1.0 255.255.255.0",
		"10.66.66.0 255.255.255.0 10.1.30.0 255.255.255.0",
		"192.168.77.0 255.255.255.0 192.168.1.0 255.255.255.0",
		"192.168.77.0 255.255.255.0 10.1.30.0 255.255.255.0",
		"172.16.0.0 255.255.0.0 192.168.1.0 255.255.255.0",
		"172.16.0.0 255.255.0.0 10.1.30.0 255.255.255.0",
	}
	if !slices.Equal(got, want) {
		t.Fatalf("plan:\n%s\nwant:\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
}

// Добавление сети: permit на каждый сегмент — после маршрута, точечно, без
// пересборки списка (unbind→bind переставил бы наш список за чужой permit-all).
func TestAddPeer_LANSegments_PermitsEachSegment(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	newSimRouter(t, fg, poster, `[]`)
	setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
	bindLANACL(fg, "Wireguard1")
	if _, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: []string{"192.168.77.0/24"}}); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{acl1 + net77 + segBr0, acl1 + net77 + segBr1}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
	posts := postsJSON(poster)
	if iRoute, iACL := indexOf(posts, route77), indexOf(posts, "access-list"); iRoute < 0 || iACL < iRoute {
		t.Fatalf("ACL обязан идти после маршрута:\n%s", strings.Join(posts, "\n"))
	}
}

func TestUpdatePeer_LANSegments_AddsAndRemovesRules(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
	bindLANACL(fg, "Wireguard1")
	if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}}); err != nil {
		t.Fatal(err)
	}
	want := []string{acl1 + net78 + segBr0, acl1 + net78 + segBr1, acl1Off + net77 + segBr0, acl1Off + net77 + segBr1}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
	// Неизменный список — ни одного ACL-вызова.
	resetPosts(poster)
	if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}}); err != nil {
		t.Fatal(err)
	}
	if got := aclParses(poster); len(got) != 0 {
		t.Fatalf("acl при неизменных сетях: %q", got)
	}
}

func TestPeerSubnets_NoLANSegments_NoACL(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	ctx := context.Background()
	if err := svc.UpdatePeer(ctx, "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}}); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.AddPeer(ctx, "Wireguard1", AddPeerRequest{Description: "x", TunnelIP: "10.66.66.3/32", RemoteSubnets: []string{"192.168.79.0/24"}}); err != nil {
		t.Fatal(err)
	}
	if err := svc.DeletePeer(ctx, "Wireguard1", "PEER1"); err != nil {
		t.Fatal(err)
	}
	if got := aclParses(poster); len(got) != 0 {
		t.Fatalf("acl без LAN-сегментов: %q", got)
	}
}

// Отказ permit → снято добавленное этим вызовом, сверка возвращена к записи,
// хранилище не тронуто.
func TestUpdatePeer_LANACLFailure_RollsBack(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
	bindLANACL(fg, "Wireguard1")
	poster.failOn = failParse(acl1 + net78 + segBr1)
	err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.77.0/24", "192.168.78.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "acl refused") {
		t.Fatalf("err = %v", err)
	}
	want := []string{acl1 + net78 + segBr0, acl1 + net78 + segBr1, acl1Off + net78 + segBr0}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
	allow, routes := sim.state("Wireguard1", "PEER1", "awgm-peer:PEER1")
	if !slices.Equal(allow, []string{"10.66.66.2/255.255.255.255", "192.168.77.0/255.255.255.0"}) || !slices.Equal(routes, []string{"192.168.77.0"}) {
		t.Fatalf("сверка не возвращена: allow=%v routes=%v", allow, routes)
	}
	if sv, _ := store.GetManagedServerByID("Wireguard1"); !slices.Equal(sv.Peers[0].RemoteSubnets, []string{"192.168.77.0/24"}) {
		t.Fatalf("store = %v", sv.Peers[0].RemoteSubnets)
	}
}

// Отказ снятия правила → уже снятые возвращаются, добавленные снимаются.
func TestUpdatePeer_LANACLRemoveFailure_RestoresRemovedRules(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
	bindLANACL(fg, "Wireguard1")
	poster.failOn = failParse(acl1Off + net77 + segBr1)
	err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}})
	if err == nil {
		t.Fatal("ждали отказ")
	}
	want := []string{
		acl1 + net78 + segBr0, acl1 + net78 + segBr1, acl1Off + net77 + segBr0, acl1Off + net77 + segBr1,
		acl1Off + net78 + segBr0, acl1Off + net78 + segBr1, acl1 + net77 + segBr0,
	}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

func TestAddPeer_LANACLFailure_RollsBack(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	sim := newSimRouter(t, fg, poster, `[]`)
	setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
	bindLANACL(fg, "Wireguard1")
	poster.failOn = failParse(acl1 + net77 + segBr1)
	_, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: []string{"192.168.77.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "acl refused") {
		t.Fatalf("err = %v", err)
	}
	if got := aclParses(poster); !slices.Contains(got, acl1Off+net77+segBr0) {
		t.Fatalf("добавленное правило не снято: %q", got)
	}
	if allow, routes := sim.state("Wireguard1", "pub-1", "awgm-peer:pub-1"); len(allow)+len(routes) != 0 {
		t.Fatalf("сироты: allow=%v routes=%v", allow, routes)
	}
	if sv, _ := store.GetManagedServerByID("Wireguard1"); len(sv.Peers) != 0 {
		t.Fatal("пир записан")
	}
}

// Отказ записи → правила ACL этого вызова откатываются вместе со сверкой.
func TestUpdatePeer_StoreFailure_UndoesACL(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	sim := newSimRouter(t, fg, poster, `[]`)
	seedSimPeer(t, store, sim)
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	bindLANACL(fg, "Wireguard1")
	sim.after = func(m map[string]interface{}) {
		if s, _ := m["parse"].(string); s == acl1+net77+segBr0 {
			_ = store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
				sv.Peers = nil
				return nil
			})
		}
	}
	err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.77.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "настройки сервера не сохранены") {
		t.Fatalf("err = %v", err)
	}
	if got, want := aclParses(poster), []string{acl1 + net77 + segBr0, acl1Off + net77 + segBr0}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
}

// Удаление пира снимает его правила; отказ снятия удаление не блокирует.
func TestDeletePeer_RemovesACLRules_BestEffort(t *testing.T) {
	for _, fail := range []bool{false, true} {
		svc, store, poster, _ := newPeerSubnetTestService(t, rcOurs77)
		seedPeer(t, store, "192.168.77.0/24")
		setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
		if fail {
			poster.failOn = failParse(acl1Off + net77 + segBr0)
		}
		if err := svc.DeletePeer(context.Background(), "Wireguard1", "PEER1"); err != nil {
			t.Fatalf("fail=%v: %v", fail, err)
		}
		if got, want := aclParses(poster), []string{acl1Off + net77 + segBr0, acl1Off + net77 + segBr1}; !slices.Equal(got, want) {
			t.Fatalf("fail=%v: acl = %q, want %q", fail, got, want)
		}
		if sv, _ := store.GetManagedServerByID("Wireguard1"); len(sv.Peers) != 0 {
			t.Fatalf("fail=%v: пир остался в записи", fail)
		}
	}
}

// Полная пересборка (SetLANSegments) включает сети всех пиров сервера.
func TestSetLANSegments_IncludesPeerSubnets(t *testing.T) {
	svc, store, poster, _ := newPeerSubnetTestService(t, `[]`)
	if err := store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
		sv.Peers = []storage.ManagedPeer{
			{PublicKey: "PEER1", TunnelIP: "10.66.66.2/32", RemoteSubnets: []string{"192.168.77.0/24"}},
			{PublicKey: "PEER2", TunnelIP: "10.66.66.3/32"},
			{PublicKey: "PEER3", TunnelIP: "10.66.66.4/32", RemoteSubnets: []string{"192.168.78.0/24"}},
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if !waitsForLock(t, svc, func() {
		if err := svc.SetLANSegments(context.Background(), "Wireguard1", []string{"Bridge0"}); err != nil {
			t.Error(err)
		}
	}) {
		t.Fatal("SetLANSegments прошёл мимо блокировки сетей пиров")
	}
	want := []string{
		acl1 + "10.66.66.0 255.255.255.0 " + segBr0, acl1 + net77 + segBr0, acl1 + net78 + segBr0,
		"interface Wireguard1 ip access-group AWGM_Wireguard1 in", "access-list AWGM_Wireguard1 auto-delete",
	}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Восстановление: план ACL включает сети восстановленных пиров — только
// принятые (занятая сеть снята с записи и в ACL не попадает).
func TestRestoreDrift_LANPlanIncludesRestoredPeerSubnets(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	newSimRouter(t, fg, poster, `[]`)
	if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard5", Address: "10.77.0.1", Mask: "255.255.255.0", ListenPort: 51825,
		PrivateKey: validPrivateKey(9), Policy: "none", LANSegments: []string{"Bridge0"},
		Peers: []storage.ManagedPeer{{PublicKey: "PEER5", TunnelIP: "10.77.0.2/32", Enabled: true, Description: "site", RemoteSubnets: []string{"172.16.5.0/24", "192.168.90.0/24"}}}}); err != nil {
		t.Fatal(err)
	}
	restoreDrift(t, svc)
	var permits []string
	for _, s := range aclParses(poster) {
		if strings.HasPrefix(s, "access-list AWGM_Wireguard5 permit") {
			permits = append(permits, s)
		}
	}
	want := []string{
		"access-list AWGM_Wireguard5 permit ip 10.77.0.0 255.255.255.0 " + segBr0,
		"access-list AWGM_Wireguard5 permit ip 192.168.90.0 255.255.255.0 " + segBr0,
	}
	if !slices.Equal(permits, want) {
		t.Fatalf("permits = %q\nwant %q", permits, want)
	}
}

// Merge-восстановление в сервер с LAN-сегментами: сети добавленного пира
// получают permit в сегменты.
func TestRestoreMerge_PermitsMergedPeerSubnets(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	newSimRouter(t, fg, poster, `[]`)
	priv := validPrivateKey(58)
	if err := store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
		sv.PrivateKey = priv
		sv.LANSegments = []string{"Bridge0"}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	pub := mustDerivePublicKey(t, priv)
	bindLANACL(fg, "Wireguard1")
	setListPublicKey(t, fg, "Wireguard1", pub)
	sv, _ := store.GetManagedServerByID("Wireguard1")
	in := []storage.ManagedPeer{{PublicKey: validPeerKey(59), TunnelIP: "10.66.66.2/32", Enabled: true, RemoteSubnets: []string{"192.168.77.0/24"}}}
	out := svc.Restore(context.Background(), []ManagedServerExport{{InterfaceName: "Wireguard1", Address: sv.Address, Mask: sv.Mask, ListenPort: sv.ListenPort, PrivateKey: priv, Policy: "none", Peers: in}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "merged" || out[0].AddedPeers != 1 {
		t.Fatalf("outcomes: %+v", out)
	}
	if got, want := aclParses(poster), []string{acl1 + net77 + segBr0}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
}

// Правило, стоявшее до вызова (NDMS: «a duplicate was found»), откат не снимает.
func TestUpdatePeer_LANACLFailure_KeepsPreexistingRule(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	sim := newSimRouter(t, fg, poster, `[]`)
	seedSimPeer(t, store, sim)
	setLANSegments(t, store, "Wireguard1", "Bridge0", "Bridge1")
	bindLANACL(fg, "Wireguard1")
	poster.respond = func(m map[string]interface{}) json.RawMessage {
		if s, _ := m["parse"].(string); s == acl1+net77+segBr0 {
			return json.RawMessage(`[{"parse":{"prompt":"(config)","status":[{"status":"error","ident":"Network::Acl","message":"a duplicate was found for the rule being set."}]}}]`)
		}
		return nil
	}
	poster.failOn = failParse(acl1 + net77 + segBr1)
	if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.77.0/24"}}); err == nil {
		t.Fatal("ждали отказ")
	}
	if got := aclParses(poster); slices.Contains(got, acl1Off+net77+segBr0) {
		t.Fatalf("снято чужое (стоявшее до вызова) правило: %q", got)
	}
}

func TestAddPeer_StoreFailure_UndoesACL(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	sim := newSimRouter(t, fg, poster, `[]`)
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	bindLANACL(fg, "Wireguard1")
	sim.after = func(m map[string]interface{}) {
		if s, _ := m["parse"].(string); s == acl1+net77+segBr0 {
			// Параллельное добавление заняло адрес — мутатор записи откажет.
			_ = store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
				sv.Peers = append(sv.Peers, storage.ManagedPeer{PublicKey: "RACE", TunnelIP: "10.66.66.2/32"})
				return nil
			})
		}
	}
	_, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: []string{"192.168.77.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "настройки сервера не сохранены") {
		t.Fatalf("err = %v", err)
	}
	if got, want := aclParses(poster), []string{acl1 + net77 + segBr0, acl1Off + net77 + segBr0}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
}

// Fix round 1: списка AWGM_ на роутере нет или он не привязан — вместо
// точечной правки полная пересборка по сетям всех пиров (у правимого — новый
// список): итог привязан и держит правила соседей.

func addStorePeer(t *testing.T, store *storage.SettingsStore, key, tunnelIP string, subnets ...string) {
	t.Helper()
	if err := store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
		sv.Peers = append(sv.Peers, storage.ManagedPeer{PublicKey: key, TunnelIP: tunnelIP, Enabled: true, RemoteSubnets: subnets})
		return nil
	}); err != nil {
		t.Fatal(err)
	}
}

// rebuildParses — пересборка без снятия (списка и привязки нет); clear —
// снятие, которое ей предшествует (только существующее).
func rebuildParses(clear []string, permits ...string) []string {
	out := append(slices.Clone(clear), acl1+"10.66.66.0 255.255.255.0 "+segBr0)
	for _, p := range permits {
		out = append(out, acl1+p+segBr0)
	}
	return append(out, "interface Wireguard1 ip access-group AWGM_Wireguard1 in", "access-list AWGM_Wireguard1 auto-delete")
}

func TestUpdatePeer_LANACLMissing_RemoveOnly_FullRebuild(t *testing.T) {
	for _, tc := range []struct {
		name  string
		prep  func(svc *Service, fg *query.FakeGetter)
		clear []string
	}{
		{"списка нет", func(*Service, *query.FakeGetter) {}, nil},
		{"привязка без списка", func(_ *Service, fg *query.FakeGetter) {
			setRunningConfig(fg, "interface Wireguard1", "    ip access-group AWGM_Wireguard1 in", "!")
		}, nil},
		// Кэш running-config помнит живой список, а на роутере его уже сняли:
		// решение — по свежему чтению.
		{"устаревший кэш", func(svc *Service, fg *query.FakeGetter) {
			bindLANACL(fg, "Wireguard1")
			_, _ = svc.queries.RunningConfig.Lines(context.Background())
			setRunningConfig(fg)
		}, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
			sim := newSimRouter(t, fg, poster, rcOurs77)
			seedSimPeer(t, store, sim, "192.168.77.0/24")
			addStorePeer(t, store, "PEER2", "10.66.66.3/32", "192.168.78.0/24")
			setLANSegments(t, store, "Wireguard1", "Bridge0")
			tc.prep(svc, fg)
			if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{}}); err != nil {
				t.Fatal(err)
			}
			if got, want := aclParses(poster), rebuildParses(tc.clear, net78); !slices.Equal(got, want) {
				t.Fatalf("acl = %q\nwant %q", got, want)
			}
			if sv, _ := store.GetManagedServerByID("Wireguard1"); len(sv.Peers[0].RemoteSubnets) != 0 {
				t.Fatalf("store = %v", sv.Peers[0].RemoteSubnets)
			}
		})
	}
}

func TestAddPeer_LANACLUnbound_FullRebuild(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	newSimRouter(t, fg, poster, `[]`)
	addStorePeer(t, store, "PEER2", "10.66.66.3/32", "192.168.78.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	// Список есть, но не привязан: permit в него дал бы голый список.
	setRunningConfig(fg, "access-list AWGM_Wireguard1", "    permit ip 10.66.66.0 255.255.255.0 "+segBr0, "!", "interface Wireguard1", "!")
	if _, err := svc.AddPeer(context.Background(), "Wireguard1", AddPeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: []string{"192.168.77.0/24"}}); err != nil {
		t.Fatal(err)
	}
	want := []string{acl1 + net78 + segBr0, acl1 + net77 + segBr0,
		"interface Wireguard1 ip access-group AWGM_Wireguard1 in", "access-list AWGM_Wireguard1 auto-delete"}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Отказ полной пересборки — та же цепочка отката: сверка к записи, запись не тронута.
func TestUpdatePeer_LANACLRebuildFailure_RollsBack(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	poster.failOn = failParse("interface Wireguard1 ip access-group AWGM_Wireguard1 in")
	if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}}); err == nil {
		t.Fatal("ждали отказ")
	}
	allow, routes := sim.state("Wireguard1", "PEER1", "awgm-peer:PEER1")
	if !slices.Equal(allow, []string{"10.66.66.2/255.255.255.255", "192.168.77.0/255.255.255.0"}) || !slices.Equal(routes, []string{"192.168.77.0"}) {
		t.Fatalf("сверка не возвращена: allow=%v routes=%v", allow, routes)
	}
	if sv, _ := store.GetManagedServerByID("Wireguard1"); !slices.Equal(sv.Peers[0].RemoteSubnets, []string{"192.168.77.0/24"}) {
		t.Fatalf("store = %v", sv.Peers[0].RemoteSubnets)
	}
}

// Отказ записи после пересборки — список пересобирается по прежним сетям.
func TestUpdatePeer_LANACLRebuild_StoreFailure_RebuildsOld(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	sim := newSimRouter(t, fg, poster, `[]`)
	seedSimPeer(t, store, sim)
	addStorePeer(t, store, "PEER2", "10.66.66.3/32", "192.168.78.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	sim.after = func(m map[string]interface{}) {
		if s, _ := m["parse"].(string); s == "access-list AWGM_Wireguard1 auto-delete" {
			_ = store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
				sv.Peers = sv.Peers[1:] // PEER1 удалён параллельно — мутатор откажет
				return nil
			})
			setLANACLRules(fg, ruleServerBr0, "permit ip "+net78+segBr0, "permit ip "+net77+segBr0)
			sim.after = nil
		}
	}
	err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.77.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "настройки сервера не сохранены") {
		t.Fatalf("err = %v", err)
	}
	// Откат — сверка к прежним сетям: только что поставленная строка снимается.
	if got, want := aclParses(poster), append(rebuildParses(nil, net77, net78), acl1Off+net77+segBr0); !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Server Update пересобирает ACL под блокировкой правок сетей пиров.
func TestUpdateServer_SubnetChange_TakesPeerSubnetsLock(t *testing.T) {
	svc, store, _ := newLANSegmentsTestService(t)
	withRunningConfig(svc)
	if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard0", Address: "10.66.66.1", Mask: "255.255.255.0", ListenPort: 51820, LANSegments: []string{"Home"}}); err != nil {
		t.Fatal(err)
	}
	if !waitsForLock(t, svc, func() {
		if err := svc.Update(context.Background(), "Wireguard0", UpdateServerRequest{Address: "10.77.77.1", Mask: "255.255.255.0", ListenPort: 51820}); err != nil {
			t.Error(err)
		}
	}) {
		t.Fatal("пересборка ACL при смене подсети прошла мимо блокировки")
	}
}

// Удаление пира: правила снимаются и тогда, когда ctx запроса отменён после
// коммита записи (отвязанный ctx).
func TestDeletePeer_ACLRemovalSurvivesCancelledCtx(t *testing.T) {
	svc, store, poster, _ := newPeerSubnetTestService(t, rcOurs77)
	seedPeer(t, store, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	ctx, cancel := context.WithCancel(context.Background())
	poster.honorCtx = true
	poster.onPost = func(m map[string]interface{}) {
		if b, _ := json.Marshal(m); strings.Contains(string(b), `{"key":"PEER1","no":true}`) {
			cancel()
		}
	}
	if err := svc.DeletePeer(ctx, "Wireguard1", "PEER1"); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{acl1Off + net77 + segBr0}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q, want %q", got, want)
	}
}

// W2-P5 п.18: пользователь как раз сохраняет сегменты — подсказка
// «пересохраните» тут неуместна, текст только называет пропавший сегмент.
func TestSetLANSegments_UnknownSegment_NoResaveHint(t *testing.T) {
	svc, _, poster, _ := newPeerSubnetTestService(t, `[]`)
	err := svc.SetLANSegments(context.Background(), "Wireguard1", []string{"Nope"})
	if !errors.Is(err, ErrUnknownLANSegment) || err.Error() != `LAN-сегмент не найден на роутере: "Nope"` {
		t.Fatalf("err = %v", err)
	}
	if len(aclParses(poster)) != 0 {
		t.Fatalf("RCI при отказе: %q", aclParses(poster))
	}
}

// W2-P5 п.19: running-config не читается — есть ли список AWGM_, неизвестно;
// правка сетей отказывает целиком до первого RCI (fail-closed), запись не
// тронута. И добавление, и правка.
func TestPeerSubnets_LANACLRunningConfigFails_RefusesBeforeRCI(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	fg.SetError("/show/running-config", errors.New("rc down"))
	ctx := context.Background()

	err := svc.UpdatePeer(ctx, "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "rc down") {
		t.Fatalf("update: err = %v", err)
	}
	_, err = svc.AddPeer(ctx, "Wireguard1", AddPeerRequest{Description: "x", TunnelIP: "10.66.66.3/32", RemoteSubnets: []string{"192.168.79.0/24"}})
	if err == nil || !strings.Contains(err.Error(), "rc down") {
		t.Fatalf("add: err = %v", err)
	}
	if posts := postsJSON(poster); len(posts) != 0 {
		t.Fatalf("RCI при отказе чтения running-config:\n%s", strings.Join(posts, "\n"))
	}
	sv, _ := store.GetManagedServerByID("Wireguard1")
	if len(sv.Peers) != 1 || !slices.Equal(sv.Peers[0].RemoteSubnets, []string{"192.168.77.0/24"}) {
		t.Fatalf("запись тронута: %+v", sv.Peers)
	}
}

// Снятие сегментов. Привязанный список с auto-delete: unbind уносит его сам
// (стенд 05.09) — `no access-list` после этого был бы E в журнале роутера.
// Состояние перечитывается после unbind.
func TestSetLANSegments_TeardownUnbindAutoDeletes_NoRemove(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	bindLANACL(fg, "Wireguard1")
	poster.onPost = func(m map[string]interface{}) {
		if s, _ := m["parse"].(string); s == aclRebind {
			setRunningConfig(fg, "interface Wireguard1", "!")
		}
	}
	if err := svc.SetLANSegments(context.Background(), "Wireguard1", nil); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{aclRebind}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Снятие сегментов, живой список без auto-delete-эффекта: unbind и `no access-list`.
func TestSetLANSegments_TeardownBoundList_FullSequence(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	bindLANACL(fg, "Wireguard1")
	if err := svc.SetLANSegments(context.Background(), "Wireguard1", nil); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{aclRebind, "no access-list AWGM_Wireguard1"}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// В списке своя строка, которой нет в плане (откат оставил сироту): точечная
// правка её не снимет, нужна сверка всего списка (F526). Чужая строка живёт.
func TestUpdatePeer_OrphanRule_Reconciles(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, rcOurs77)
	sim := newSimRouter(t, fg, poster, rcOurs77)
	seedSimPeer(t, store, sim, "192.168.77.0/24")
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	setLANACLRules(fg, ruleServerBr0, "permit ip 192.168.77.0 255.255.255.0 "+segBr1,
		"permit ip 10.9.9.0 255.255.255.0 "+segBr0)
	if err := svc.UpdatePeer(context.Background(), "Wireguard1", "PEER1", UpdatePeerRequest{Description: "branch", TunnelIP: "10.66.66.2/32", RemoteSubnets: &[]string{"192.168.78.0/24"}}); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{acl1 + net78 + segBr0, acl1Off + net77 + segBr1}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// #1159: веб-морда пишет новые правила в первый привязанный `in`-список, то
// есть в наш AWGM_<iface>, поэтому в нём лежат и чужие строки.

const (
	ruleServerBr0 = "permit ip 10.66.66.0 255.255.255.0 " + segBr0
	ruleUserICMP  = "permit icmp 0.0.0.0 0.0.0.0 0.0.0.0 0.0.0.0"
)

// setLANACLRules — привязанный AWGM_Wireguard1 с auto-delete и строками rules.
func setLANACLRules(fg *query.FakeGetter, rules ...string) {
	lines := []string{"access-list AWGM_Wireguard1"}
	for _, r := range rules {
		lines = append(lines, "    "+r)
	}
	lines = append(lines, "    auto-delete", "!",
		"interface Wireguard1", "    ip access-group AWGM_Wireguard1 in", "!")
	setRunningConfig(fg, lines...)
}

// Рестарт демона: план на месте, чужие строки любой формы — ни одной мутации.
func TestApplyLANSegments_RestartKeepsUserRules(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	setLANACLRules(fg, ruleServerBr0, ruleUserICMP,
		"permit ip 10.66.66.0 255.255.255.0 8.8.8.0 255.255.255.0", // наша сеть, но не LAN
		"permit ip 10.77.0.2 255.255.255.255 "+segBr0)              // LAN, но не наша сеть
	if err := svc.ApplyLANSegmentsToInterface(context.Background(), "Wireguard1", "10.66.66.1", "255.255.255.0", []string{"Bridge0"}); err != nil {
		t.Fatal(err)
	}
	if got := aclParses(poster); len(got) != 0 {
		t.Fatalf("мутации при совпавшем плане: %q", got)
	}
}

// Правило плана снято в веб-морде: возвращается одно оно, без пересборки.
func TestApplyLANSegments_MissingRuleAddedInPlace(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	setLANACLRules(fg, ruleUserICMP)
	if err := svc.ApplyLANSegmentsToInterface(context.Background(), "Wireguard1", "10.66.66.1", "255.255.255.0", []string{"Bridge0"}); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{acl1 + "10.66.66.0 255.255.255.0 " + segBr0}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Смена сегмента: сначала новый permit, потом снятие своей старой строки;
// доступ не пропадает, чужое правило на месте.
func TestSetLANSegments_SwitchKeepsUserRule(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	setLANACLRules(fg, ruleServerBr0, ruleUserICMP)
	if err := svc.SetLANSegments(context.Background(), "Wireguard1", []string{"Bridge1"}); err != nil {
		t.Fatal(err)
	}
	want := []string{acl1 + "10.66.66.0 255.255.255.0 " + segBr1, acl1Off + "10.66.66.0 255.255.255.0 " + segBr0}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Сегменты сняты, но в списке чужое правило: список и привязка остаются ему.
func TestSetLANSegments_TeardownKeepsUserRule(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	setLANACLRules(fg, ruleServerBr0, ruleUserICMP)
	if err := svc.SetLANSegments(context.Background(), "Wireguard1", nil); err != nil {
		t.Fatal(err)
	}
	if got, want := aclParses(poster), []string{acl1Off + "10.66.66.0 255.255.255.0 " + segBr0}; !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Смена подсети сервера: строка прежней подсети — своя и снимается, чужая
// остаётся.
func TestUpdateServer_SubnetChange_RemovesFormerRule(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	setLANSegments(t, store, "Wireguard1", "Bridge0")
	setLANACLRules(fg, ruleServerBr0, ruleUserICMP)
	if err := svc.Update(context.Background(), "Wireguard1", UpdateServerRequest{Address: "10.77.77.1", Mask: "255.255.255.0", ListenPort: 51821}); err != nil {
		t.Fatal(err)
	}
	want := []string{acl1 + "10.77.77.0 255.255.255.0 " + segBr0, acl1Off + "10.66.66.0 255.255.255.0 " + segBr0}
	if got := aclParses(poster); !slices.Equal(got, want) {
		t.Fatalf("acl = %q\nwant %q", got, want)
	}
}

// Список не прочитан — чьи в нём правила, неизвестно: не шлём ничего.
func TestApplyLANSegments_RunningConfigFails_NoMutation(t *testing.T) {
	for _, segs := range [][]string{{"Bridge0"}, nil} {
		svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
		fg.SetError("/show/running-config", errors.New("rc down"))
		err := svc.ApplyLANSegmentsToInterface(context.Background(), "Wireguard1", "10.66.66.1", "255.255.255.0", segs)
		if err == nil || !strings.Contains(err.Error(), "rc down") {
			t.Fatalf("segs=%v: err = %v", segs, err)
		}
		if got := aclParses(poster); len(got) != 0 {
			t.Fatalf("segs=%v: мутации вслепую: %q", segs, got)
		}
	}
}

// Снятие при непривязанном списке с чужой строкой: привязывать нечего.
func TestSetLANSegments_TeardownUnboundList_NoBind(t *testing.T) {
	svc, _, poster, fg := newPeerSubnetTestService(t, `[]`)
	setRunningConfig(fg, "access-list AWGM_Wireguard1", "    "+ruleUserICMP, "!", "interface Wireguard1", "!")
	if err := svc.SetLANSegments(context.Background(), "Wireguard1", nil); err != nil {
		t.Fatal(err)
	}
	if got := aclParses(poster); len(got) != 0 {
		t.Fatalf("acl = %q", got)
	}
}
