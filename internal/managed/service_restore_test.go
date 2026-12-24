package managed

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"reflect"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type restoreLiveGetter struct {
	live  map[string]restoreLiveEntry
	asc   map[string]map[string]string
	rcErr error // сбой чтения дерева /show/rc/interface/
	ifErr error // сбой чтения /show/interface/
	// onRC зовётся при каждом чтении дерева rc; honorCtx — отменённый запрос не
	// выполняется, как у настоящего транспорта.
	onRC     func()
	honorCtx bool
}

type restoreLiveEntry struct {
	Present   bool
	Address   string
	Mask      string
	PublicKey string
	RC        string // запись дерева rc целиком; пусто — только ASC
	List      string // запись списка целиком
}

func (g *restoreLiveGetter) Get(ctx context.Context, path string, out any) error {
	if g.honorCtx && ctx.Err() != nil {
		return ctx.Err()
	}
	// Дерево rc (F546): присутствующие интерфейсы без пиров, ASC — последний
	// записанный POST-ом.
	if path == "/show/rc/interface/" {
		if g.rcErr != nil {
			return g.rcErr
		}
		if g.onRC != nil {
			g.onRC()
		}
		tree := map[string]any{}
		for name, ent := range g.live {
			if !ent.Present {
				continue
			}
			if ent.RC != "" {
				tree[name] = json.RawMessage(ent.RC)
				continue
			}
			src, ok := g.asc[name]
			if !ok {
				src = map[string]string{
					"jc": "0", "jmin": "0", "jmax": "0", "s1": "0", "s2": "0",
					"h1": "", "h2": "", "h3": "", "h4": "",
					"s3": "0", "s4": "0",
				}
			}
			tree[name] = map[string]any{"wireguard": map[string]any{"asc": src}}
		}
		b, _ := json.Marshal(tree)
		return json.Unmarshal(b, out)
	}
	if path != "/show/interface/" {
		return errors.New("unsupported path: " + path)
	}
	if g.ifErr != nil {
		return g.ifErr
	}
	m := map[string]json.RawMessage{}
	for name, ent := range g.live {
		if !ent.Present {
			continue
		}
		if ent.List != "" {
			m[name] = json.RawMessage(ent.List)
			continue
		}
		addr := ent.Address
		if addr == "" {
			addr = "10.0.0.1"
		}
		mask := ent.Mask
		if mask == "" {
			mask = "255.255.255.0"
		}
		entry := map[string]any{
			"id":             name,
			"interface-name": name,
			"type":           "Wireguard",
			"description":    ManagedServerDescription,
			"address":        addr,
			"mask":           mask,
			// Runtime сервера — из снимка списка (F546): поля те же, что у
			// точечного ответа (GetRaw ниже).
			"state":     "up",
			"link":      "up",
			"connected": "yes",
			"wireguard": map[string]any{
				"public-key": ent.PublicKey,
				"peer":       []map[string]any{},
			},
		}
		raw, _ := json.Marshal(entry)
		m[name] = raw
	}
	b, _ := json.Marshal(m)
	return json.Unmarshal(b, out)
}

func (g *restoreLiveGetter) applyPost(payload map[string]interface{}) {
	intf, ok := payload["interface"].(map[string]interface{})
	if !ok {
		return
	}
	for ifaceName, raw := range intf {
		cfg, ok := raw.(map[string]interface{})
		if !ok {
			continue
		}
		// Создание и снятие интерфейса видны в списке сразу, как на роутере:
		// иначе кэш InterfaceStore счёл бы созданный отсутствующим (F546).
		if no, _ := cfg["no"].(bool); no {
			if ent, ok := g.live[ifaceName]; ok {
				ent.Present = false
				g.live[ifaceName] = ent
			}
		} else if len(cfg) == 0 {
			if g.live == nil {
				g.live = map[string]restoreLiveEntry{}
			}
			ent := g.live[ifaceName]
			ent.Present = true
			g.live[ifaceName] = ent
		}
		wg, ok := cfg["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		ascRaw, has := wg["asc"]
		if !has {
			continue
		}
		if g.asc == nil {
			g.asc = map[string]map[string]string{}
		}
		if clear, ok := ascRaw.(map[string]interface{}); ok {
			if no, ok := clear["no"].(bool); ok && no {
				g.asc[ifaceName] = map[string]string{
					"jc": "0", "jmin": "0", "jmax": "0", "s1": "0", "s2": "0",
					"h1": "", "h2": "", "h3": "", "h4": "",
					"s3": "0", "s4": "0",
				}
				continue
			}
		}
		ascMap, ok := ascRaw.(map[string]interface{})
		if !ok {
			// Fallback for map[any]any-like payloads.
			b, _ := json.Marshal(ascRaw)
			_ = json.Unmarshal(b, &ascMap)
		}
		state := map[string]string{}
		for k, v := range ascMap {
			switch val := v.(type) {
			case string:
				state[k] = val
			default:
				state[k] = strings.TrimSuffix(strings.TrimSuffix(fmt.Sprintf("%v", val), ".0"), ".")
			}
		}
		if _, ok := state["s3"]; !ok {
			state["s3"] = "0"
		}
		if _, ok := state["s4"]; !ok {
			state["s4"] = "0"
		}
		g.asc[ifaceName] = state
	}
}

// GetRaw/Post — точечных чтений интерфейса нет (F546): список — Get, имена
// ядра — таблица ndms.KernelName.
func (g *restoreLiveGetter) GetRaw(ctx context.Context, path string) ([]byte, error) {
	return nil, errors.New("unsupported path: " + path)
}

func (g *restoreLiveGetter) Post(ctx context.Context, payload any) (json.RawMessage, error) {
	return nil, errors.New("unsupported payload")
}

func mustDerivePublicKey(t *testing.T, privateKey string) string {
	t.Helper()
	pub, err := derivePublicKeyFromPrivate(privateKey)
	if err != nil {
		t.Fatalf("derive pub key: %v", err)
	}
	return pub
}

func validPrivateKey(seed byte) string {
	raw := make([]byte, 32)
	for i := range raw {
		raw[i] = seed
	}
	return base64.StdEncoding.EncodeToString(raw)
}

// validPeerKey — 44-символьный base64 из 32 байт. Preflight мержа отвергает
// всё, что не разбирается в ключ WireGuard, поэтому фикстуры merge-путей
// не могут пользоваться литералами вида "PUB1".
func validPeerKey(seed byte) string { return validPrivateKey(seed) }

func TestRestore_CreatesNewServerHappyPath(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()

	// stateAwareGetter answers /show/interface/ from the live SettingsStore
	// so preflight's listUsedSubnets does not panic on nil queries.
	getter := &stateAwareGetter{store: store}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	outcomes := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Description:   "Home VPN",
		Address:       "10.99.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51900,
		PrivateKey:    validPrivateKey(1),
		NATEnabled:    true,
		Peers:         []storage.ManagedPeer{},
	}}, RestoreOptions{})

	if len(outcomes) != 1 || outcomes[0].Action != "created" {
		t.Fatalf("outcomes: %+v", outcomes)
	}
	// create + configure + set-key + set-NAT = at least 4 RCI calls.
	if len(poster.posts) < 4 {
		t.Errorf("expected at least 4 RCI calls (create, configure, set-key, set-NAT); got %d", len(poster.posts))
	}
	got, ok := store.GetManagedServerByID("Wireguard0")
	if !ok {
		t.Fatalf("server not persisted to storage")
	}
	if strings.TrimSpace(got.PrivateKey) == "" {
		t.Errorf("PrivateKey not persisted: got empty")
	}
}

func TestRestoreDrift_CreatesInterfaceWhenOnlyStorageExists(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Description:   "Drifted",
		Address:       "10.40.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51830,
		PrivateKey:    validPrivateKey(2),
		Policy:        "none",
		Peers:         []storage.ManagedPeer{},
	})

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	drift, err := s.Drift(context.Background())
	if err != nil {
		t.Fatalf("Drift: %v", err)
	}
	out := s.RestoreDrift(context.Background(), drift, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	if len(poster.posts) < 4 {
		t.Fatalf("expected create/configure/key/nat posts, got %d", len(poster.posts))
	}
}

func TestRestoreDrift_CreatesInterfaceAndPeers(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Description:   "Drifted",
		Address:       "10.41.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51831,
		PrivateKey:    validPrivateKey(3),
		Policy:        "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: "PUBX", TunnelIP: "10.41.0.2/32", Enabled: true},
		},
	})

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	drift, err := s.Drift(context.Background())
	if err != nil {
		t.Fatalf("Drift: %v", err)
	}
	out := s.RestoreDrift(context.Background(), drift, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	foundPeerAdd := false
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		wg0, ok := iface["Wireguard0"].(map[string]interface{})
		if !ok {
			continue
		}
		wg, ok := wg0["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		if _, ok := wg["peer"]; ok {
			foundPeerAdd = true
			break
		}
	}
	if !foundPeerAdd {
		t.Fatalf("expected peer add payload during drift restore")
	}
}

func TestRestore_DoesNotCleanupWhenCreateFails(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{err: errors.New("already exists")}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.50.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51840,
		PrivateKey:    validPrivateKey(4),
		Policy:        "none",
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "failed" {
		t.Fatalf("outcomes: %+v", out)
	}
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		if row, ok := iface["Wireguard0"].(map[string]interface{}); ok {
			if no, ok := row["no"].(bool); ok && no {
				t.Fatalf("unexpected cleanup delete payload on failed create: %+v", post)
			}
		}
	}
}

func TestRestore_MergeRejectsDuplicatePeerPublicKey(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.60.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51850,
		PrivateKey:    validPrivateKey(5),
		Policy:        "none",
		Peers:         []storage.ManagedPeer{},
	})

	priv := validPrivateKey(5)
	pub := mustDerivePublicKey(t, priv)
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {
		Present:   true,
		Address:   "10.60.0.1",
		Mask:      "255.255.255.0",
		PublicKey: pub,
	}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.60.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51850,
		PrivateKey:    priv,
		Policy:        "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: validPeerKey(11), TunnelIP: "10.60.0.2/32", Enabled: true},
			{PublicKey: validPeerKey(11), TunnelIP: "10.60.0.3/32", Enabled: true},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "conflict" {
		t.Fatalf("outcomes: %+v", out)
	}
	if len(out[0].Conflicts) == 0 || !strings.Contains(out[0].Conflicts[0], "публичный ключ клиента «") {
		t.Fatalf("unexpected conflicts: %+v", out[0].Conflicts)
	}
	if len(poster.posts) != 0 {
		t.Fatalf("expected no RCI calls on merge preflight failure, got %d", len(poster.posts))
	}
}

// F150: чужой бэкап приносил пира с ключом, который не разбирается в 32
// байта base64. Он доезжал до NDMS, а логи резали его как pubkey[:8].
func TestRestore_MergeRejectsInvalidPublicKey(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(6)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.62.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51852,
		PrivateKey:    priv,
		Policy:        "none",
		Peers:         []storage.ManagedPeer{},
	})

	pub := mustDerivePublicKey(t, priv)
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {
		Present:   true,
		Address:   "10.62.0.1",
		Mask:      "255.255.255.0",
		PublicKey: pub,
	}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.62.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51852,
		PrivateKey:    priv,
		Policy:        "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: "not-base64!!", TunnelIP: "10.62.0.2/32", Enabled: true},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "conflict" {
		t.Fatalf("outcomes: %+v", out)
	}
	if len(out[0].Conflicts) == 0 || !strings.Contains(out[0].Conflicts[0], "повреждён") {
		t.Fatalf("unexpected conflicts: %+v", out[0].Conflicts)
	}
	if len(poster.posts) != 0 {
		t.Fatalf("expected no RCI calls on merge preflight failure, got %d", len(poster.posts))
	}
}

// F153: ASC применялся ДО добавления пиров, поэтому сигнатура из
// ASC-снимка не доставалась пирам, которые тот же мерж и создавал.
func TestRestore_MergeASCSignatureReachesPeersAddedInSameMerge(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(56)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.63.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51853,
		PrivateKey:    priv,
		Policy:        "none",
		Peers:         []storage.ManagedPeer{},
	})

	pub := mustDerivePublicKey(t, priv)
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {
		Present:   true,
		Address:   "10.63.0.1",
		Mask:      "255.255.255.0",
		PublicKey: pub,
	}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	newPeer := validPeerKey(57)
	asc := json.RawMessage(`{"jc":3,"jmin":77,"jmax":266,"s1":18,"s2":29,"h1":"103994526","h2":"1201929360","h3":"2403636727","h4":"3602647725","i1":"<b 0x0a>"}`)
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.63.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51853,
		PrivateKey:    priv,
		Policy:        "none",
		ASC:           asc,
		Peers: []storage.ManagedPeer{
			{PublicKey: newPeer, TunnelIP: "10.63.0.2/32", Enabled: true},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "merged" || out[0].AddedPeers != 1 {
		t.Fatalf("outcomes: %+v", out)
	}

	got, ok := store.GetManagedServerByID("Wireguard0")
	if !ok {
		t.Fatalf("server not persisted")
	}
	if got.LegacyI1 != "" {
		t.Fatalf("server must keep no signature after merge, got: %+v", got)
	}
	if len(got.Peers) != 1 || got.Peers[0].I1 != "<b 0x0a>" {
		t.Fatalf("peer added by this merge must inherit the ASC signature, got: %+v", got.Peers)
	}
}

// Битый ASC-снимок обязан остановить восстановление, а не молча записать
// сервер без сигнатуры: разбор i1..i5 больше не глотает ошибку.
func TestRestore_MalformedASCFailsWithoutPartialWrite(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.65.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51855,
		PrivateKey:    validPrivateKey(60),
		Policy:        "none",
		ASC:           json.RawMessage(`{"jc":3,`),
		Peers:         []storage.ManagedPeer{},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "failed" {
		t.Fatalf("outcomes: %+v", out)
	}
	if _, ok := store.GetManagedServerByID("Wireguard0"); ok {
		t.Fatal("сервер не должен попасть в стор при битом ASC")
	}
}

// F153: ASC теперь применяется после пиров, поэтому его отказ приходит уже
// с добавленными пирами — отчёт обязан их показать, иначе оператор считает
// мерж несостоявшимся и повторяет импорт.
func TestRestore_MergeASCFailureStillReportsAddedPeers(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(58)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.64.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51854,
		PrivateKey:    priv,
		Policy:        "none",
		Peers:         []storage.ManagedPeer{},
	})

	pub := mustDerivePublicKey(t, priv)
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {
		Present:   true,
		Address:   "10.64.0.1",
		Mask:      "255.255.255.0",
		PublicKey: pub,
	}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	// Без onPost роутер «не принимает» ASC: readback остаётся нулевым и
	// verifyASCParamsApplied падает уже после того, как пир добавлен.
	poster := &fakePoster{}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	asc := json.RawMessage(`{"jc":3,"jmin":77,"jmax":266,"s1":18,"s2":29,"h1":"103994526","h2":"1201929360","h3":"2403636727","h4":"3602647725"}`)
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.64.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51854,
		PrivateKey:    priv,
		Policy:        "none",
		ASC:           asc,
		Peers: []storage.ManagedPeer{
			{PublicKey: validPeerKey(59), TunnelIP: "10.64.0.2/32", Enabled: true},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "failed" {
		t.Fatalf("outcomes: %+v", out)
	}
	if out[0].AddedPeers != 1 {
		t.Fatalf("failed outcome must carry the peers already merged, got: %+v", out[0])
	}
	if !strings.HasPrefix(out[0].Error, "клиенты добавлены, но параметры обфускации не применены: ") {
		t.Fatalf("error: %q", out[0].Error)
	}
}

func TestRestore_MergeAppliesASCAndPersistsIFields(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(55)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.61.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51851,
		PrivateKey:    priv,
		Policy:        "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: "P1", TunnelIP: "10.61.0.2/32", Enabled: true},
			{PublicKey: "P2", TunnelIP: "10.61.0.3/32", Enabled: true, I1: "OWN", SignatureProfile: "dns"},
		},
	})

	pub := mustDerivePublicKey(t, priv)
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {
		Present:   true,
		Address:   "10.61.0.1",
		Mask:      "255.255.255.0",
		PublicKey: pub,
	}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	asc := json.RawMessage(`{"jc":3,"jmin":77,"jmax":266,"s1":18,"s2":29,"h1":"103994526","h2":"1201929360","h3":"2403636727","h4":"3602647725","i1":"AA","i2":"BB","i3":"CC","i4":"DD","i5":"EE"}`)
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.61.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51851,
		PrivateKey:    priv,
		Policy:        "none",
		ASC:           asc,
		Peers:         []storage.ManagedPeer{},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "merged" {
		t.Fatalf("outcomes: %+v", out)
	}

	foundASC := false
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		wg0, ok := iface["Wireguard0"].(map[string]interface{})
		if !ok {
			continue
		}
		wg, ok := wg0["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		ascPayload, ok := wg["asc"].(map[string]interface{})
		if !ok {
			continue
		}
		if _, hasI1 := ascPayload["i1"]; hasI1 {
			t.Fatalf("i1 must be stripped before NDMS ASC apply payload")
		}
		if _, hasJC := ascPayload["jc"]; hasJC {
			foundASC = true
		}
	}
	if !foundASC {
		t.Fatalf("expected ASC payload in merge path")
	}

	got, ok := store.GetManagedServerByID("Wireguard0")
	if !ok {
		t.Fatalf("server not persisted")
	}
	if got.LegacyI1 != "" || got.LegacyI2 != "" || got.LegacyI3 != "" || got.LegacyI4 != "" || got.LegacyI5 != "" {
		t.Fatalf("server must keep no signature after merge, got: %+v", got)
	}
	if got.Peers[0].I1 != "AA" || got.Peers[0].I2 != "BB" || got.Peers[0].I3 != "CC" || got.Peers[0].I4 != "DD" || got.Peers[0].I5 != "EE" {
		t.Fatalf("peer without own signature must inherit from merge ASC input, got: %+v", got.Peers[0])
	}
	if got.Peers[0].SignatureProfile != "" {
		t.Fatalf("inherited signature has no known profile, got: %q", got.Peers[0].SignatureProfile)
	}
	if got.Peers[1].I1 != "OWN" || got.Peers[1].SignatureProfile != "dns" {
		t.Fatalf("peer with its own signature must keep it, got: %+v", got.Peers[1])
	}
}

func TestRestore_PolicyNoneDoesNotEmitClearOnCreate(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.80.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51870,
		PrivateKey:    validPrivateKey(6),
		Policy:        "none",
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	for _, post := range poster.posts {
		ipObj, ok := post["ip"].(map[string]interface{})
		if !ok {
			continue
		}
		hotspot, ok := ipObj["hotspot"].(map[string]interface{})
		if !ok {
			continue
		}
		pol, ok := hotspot["policy"].(map[string]interface{})
		if !ok {
			continue
		}
		if no, ok := pol["no"].(bool); ok && no {
			t.Fatalf("unexpected clear policy payload on create: %+v", post)
		}
	}
}

func TestRestore_PolicyProfileEmitsSetOnCreate(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.81.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51871,
		PrivateKey:    validPrivateKey(7),
		Policy:        "Policy0",
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	foundSetPolicy := false
	for _, post := range poster.posts {
		ipObj, ok := post["ip"].(map[string]interface{})
		if !ok {
			continue
		}
		hotspot, ok := ipObj["hotspot"].(map[string]interface{})
		if !ok {
			continue
		}
		pol, ok := hotspot["policy"].(map[string]interface{})
		if !ok {
			continue
		}
		if access, ok := pol["policy"].(string); ok && access == "Policy0" {
			foundSetPolicy = true
			break
		}
	}
	if !foundSetPolicy {
		t.Fatalf("expected set policy payload on create")
	}
}

func TestRestore_BatchDuplicateNamesReturnsOneOutcomePerInput(t *testing.T) {
	s := &Service{}
	in := []ManagedServerExport{
		{InterfaceName: "Wireguard0", Address: "10.90.0.1", Mask: "255.255.255.0", ListenPort: 51820, PrivateKey: "K1"},
		{InterfaceName: "Wireguard0", Address: "10.91.0.1", Mask: "255.255.255.0", ListenPort: 51820, PrivateKey: "K2"},
	}
	out := s.restoreWithMode(context.Background(), in, RestoreOptions{}, false)
	if len(out) != len(in) {
		t.Fatalf("len(out)=%d want %d", len(out), len(in))
	}
	for _, o := range out {
		if o.Action != "conflict" {
			t.Fatalf("unexpected action: %+v", o)
		}
	}
}

func TestRestore_RenamePersistRollbackRestoresOldOnAddFailure(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.95.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51825,
		PrivateKey:    validPrivateKey(8),
		Policy:        "none",
	})
	// Occupy would-be target in storage so AddManagedServer(target) fails.
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard1",
		Address:       "10.96.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51826,
		PrivateKey:    "OTHER=",
		Policy:        "none",
	})

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{
		"Wireguard0": {Present: true, Address: "10.95.0.1", Mask: "255.255.255.0", PublicKey: mustDerivePublicKey(t, validPrivateKey(99))},
		"Wireguard1": {Present: false},
	}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	// Drift-mode direct call to exercise rename persist path.
	out := s.restoreWithMode(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.97.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51835,
		PrivateKey:    validPrivateKey(8),
		Policy:        "none",
	}}, RestoreOptions{AllowRenumber: true}, true)
	if len(out) != 1 || out[0].Action != "failed" {
		t.Fatalf("outcomes: %+v", out)
	}
	if _, ok := store.GetManagedServerByID("Wireguard0"); !ok {
		t.Fatalf("old storage entry must remain after rename add failure")
	}
}

func TestRestore_InvalidPrivateKeyConflictsBeforeRCI(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.200.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    52000,
		PrivateKey:    "not-base64-private-key",
		Policy:        "none",
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "conflict" {
		t.Fatalf("outcomes: %+v", out)
	}
	if len(out[0].Conflicts) == 0 || !strings.Contains(out[0].Conflicts[0], "приватный ключ сервера повреждён") {
		t.Fatalf("unexpected conflicts: %+v", out[0].Conflicts)
	}
	if len(poster.posts) != 0 {
		t.Fatalf("expected no RCI calls for invalid private key, got %d", len(poster.posts))
	}
}

func TestRestore_LiveSameAddressMaskButDifferentIdentityDoesNotMerge(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	privStored := validPrivateKey(10)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.100.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51910,
		PrivateKey:    privStored,
		Policy:        "none",
	})

	foreignPriv := validPrivateKey(11)
	foreignPub := mustDerivePublicKey(t, foreignPriv)
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{
		"Wireguard0": {
			Present:   true,
			Address:   "10.100.0.1",
			Mask:      "255.255.255.0",
			PublicKey: foreignPub, // same subnet, different identity
		},
	}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.100.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51910,
		PrivateKey:    privStored,
		Policy:        "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: "PUB-NEW", TunnelIP: "10.100.0.2/32", Enabled: true},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "conflict" {
		t.Fatalf("outcomes: %+v", out)
	}
	if !strings.Contains(strings.Join(out[0].Conflicts, " "), "номер интерфейса занят другим сервером") {
		t.Fatalf("unexpected conflicts: %+v", out[0].Conflicts)
	}
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		if wg0, ok := iface["Wireguard0"].(map[string]interface{}); ok {
			if _, ok := wg0["wireguard"]; ok {
				t.Fatalf("must not merge/add peers into foreign live identity")
			}
		}
	}
}

func TestRestore_LiveInterfaceWithNilWGServersIsTreatedAsForeignOccupied(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(22)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.140.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51960,
		PrivateKey:    priv,
		Policy:        "none",
	})

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{
		"Wireguard0": {
			Present: true,
			Address: "10.140.0.1",
			Mask:    "255.255.255.0",
		},
	}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces: ifaces,
		// WGServers intentionally nil to verify safe behavior:
		// live exists but identity cannot be proven -> treat as foreign occupied slot.
		WGServers: nil,
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.140.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51960,
		PrivateKey:    priv,
		Policy:        "none",
	}}, RestoreOptions{AllowRenumber: false})

	if len(out) != 1 || out[0].Action != "conflict" {
		t.Fatalf("outcomes: %+v", out)
	}
	if !strings.Contains(strings.Join(out[0].Conflicts, " "), "номер интерфейса занят другим сервером") {
		t.Fatalf("unexpected conflicts: %+v", out[0].Conflicts)
	}
	if len(poster.posts) != 0 {
		t.Fatalf("expected no RCI calls for foreign occupied slot, got %d", len(poster.posts))
	}
}

func TestRestore_AllowRenumberWithStorageSameIdentityUsesRenamePersistMode(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(12)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.110.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51920,
		PrivateKey:    priv,
		Policy:        "none",
	})

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{
		"Wireguard0": {Present: true, Address: "10.110.0.1", Mask: "255.255.255.0", PublicKey: mustDerivePublicKey(t, validPrivateKey(13))},
		"Wireguard1": {Present: false},
	}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.120.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51930,
		PrivateKey:    priv,
		Policy:        "none",
	}}, RestoreOptions{AllowRenumber: true})
	if len(out) != 1 || out[0].Action != "renamed" {
		t.Fatalf("outcomes: %+v", out)
	}
	if _, ok := store.GetManagedServerByID("Wireguard0"); ok {
		t.Fatalf("old storage entry must be renamed away")
	}
	if _, ok := store.GetManagedServerByID("Wireguard1"); !ok {
		t.Fatalf("renamed storage entry Wireguard1 not found")
	}
}

func TestRestore_RenumberDoesNotExcludeOldForeignSlotFromConflicts(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	priv := validPrivateKey(14)
	_ = store.AddManagedServer(storage.ManagedServer{
		InterfaceName: "Wireguard0",
		Address:       "10.130.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51940,
		PrivateKey:    priv,
		Policy:        "none",
	})

	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{
		"Wireguard0": {Present: true, Address: "10.130.0.1", Mask: "255.255.255.0", PublicKey: mustDerivePublicKey(t, validPrivateKey(15))},
		"Wireguard1": {Present: false},
	}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	s := &Service{settings: store, queries: queries}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.130.0.1", // overlaps foreign live slot on old name
		Mask:          "255.255.255.0",
		ListenPort:    51950,
		PrivateKey:    priv,
		Policy:        "none",
	}}, RestoreOptions{AllowRenumber: true})
	if len(out) != 1 || out[0].Action != "conflict" {
		t.Fatalf("outcomes: %+v", out)
	}
}

func TestRestore_AddPeerRespectsEnabledFlag(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.70.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51860,
		PrivateKey:    validPrivateKey(9),
		Policy:        "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: "PUB2", TunnelIP: "10.70.0.2/32", Enabled: false},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}

	foundConnectFalse := false
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		wg0, ok := iface["Wireguard0"].(map[string]interface{})
		if !ok {
			continue
		}
		wg, ok := wg0["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		switch peers := wg["peer"].(type) {
		case []interface{}:
			if len(peers) == 0 {
				continue
			}
			first, ok := peers[0].(map[string]interface{})
			if !ok {
				continue
			}
			if c, ok := first["connect"].(bool); ok && !c {
				foundConnectFalse = true
				break
			}
		case []map[string]interface{}:
			if len(peers) == 0 {
				continue
			}
			if c, ok := peers[0]["connect"].(bool); ok && !c {
				foundConnectFalse = true
				break
			}
		}
	}
	if !foundConnectFalse {
		t.Fatalf("expected connect=false in peer add payload")
	}
}

func TestRestore_AppliesASCAndPersistsIFields(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	asc := json.RawMessage(`{"jc":3,"jmin":77,"jmax":266,"s1":18,"s2":29,"h1":"103994526","h2":"1201929360","h3":"2403636727","h4":"3602647725","i1":"AA","i2":"BB","i3":"CC","i4":"DD","i5":"EE"}`)
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.170.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    52010,
		PrivateKey:    validPrivateKey(31),
		Policy:        "none",
		ASC:           asc,
		Peers: []storage.ManagedPeer{
			{PublicKey: "P1", TunnelIP: "10.170.0.2/32", Enabled: true},
			{PublicKey: "P2", TunnelIP: "10.170.0.3/32", Enabled: true, I1: "OWN", SignatureProfile: "dns"},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}

	foundASC := false
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		wg0, ok := iface["Wireguard0"].(map[string]interface{})
		if !ok {
			continue
		}
		wg, ok := wg0["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		ascPayload, ok := wg["asc"].(map[string]interface{})
		if !ok {
			continue
		}
		if _, hasI1 := ascPayload["i1"]; hasI1 {
			t.Fatalf("i1 must be stripped before NDMS ASC apply payload")
		}
		if _, hasJC := ascPayload["jc"]; hasJC {
			foundASC = true
		}
	}
	if !foundASC {
		t.Fatalf("expected ASC apply payload during restore")
	}

	got, ok := store.GetManagedServerByID("Wireguard0")
	if !ok {
		t.Fatalf("server not persisted")
	}
	if got.LegacyI1 != "" || got.LegacyI2 != "" || got.LegacyI3 != "" || got.LegacyI4 != "" || got.LegacyI5 != "" {
		t.Fatalf("server must keep no signature after restore, got: %+v", got)
	}
	if got.Peers[0].I1 != "AA" || got.Peers[0].I2 != "BB" || got.Peers[0].I3 != "CC" || got.Peers[0].I4 != "DD" || got.Peers[0].I5 != "EE" {
		t.Fatalf("peer without own signature must inherit from ASC input, got: %+v", got.Peers[0])
	}
	if got.Peers[1].I1 != "OWN" || got.Peers[1].SignatureProfile != "dns" {
		t.Fatalf("peer with its own signature must keep it, got: %+v", got.Peers[1])
	}
}

func TestRestore_OldBackupServerSignatureGoesToPeers(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	// Бэкап до схемы 36: сигнатура лежит у сервера, ASC-снимка нет.
	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.171.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    52011,
		PrivateKey:    validPrivateKey(32),
		Policy:        "none",
		LegacyI1:      "<b 0x0a>",
		LegacyI3:      "<t>",
		Peers: []storage.ManagedPeer{
			{PublicKey: "P1", TunnelIP: "10.171.0.2/32", Enabled: true},
			{PublicKey: "P2", TunnelIP: "10.171.0.3/32", Enabled: true, I1: "<b 0xff>", SignatureProfile: "sip"},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}

	got, ok := store.GetManagedServerByID("Wireguard0")
	if !ok {
		t.Fatalf("server not persisted")
	}
	if got.LegacyI1 != "" || got.LegacyI3 != "" {
		t.Fatalf("server signature must not survive restore, got: %+v", got)
	}
	if got.Peers[0].I1 != "<b 0x0a>" || got.Peers[0].I3 != "<t>" || got.Peers[0].SignatureProfile != "" {
		t.Fatalf("peer without own signature must inherit server's, got: %+v", got.Peers[0])
	}
	if got.Peers[1].I1 != "<b 0xff>" || got.Peers[1].I3 != "" || got.Peers[1].SignatureProfile != "sip" {
		t.Fatalf("peer with its own signature must keep it, got: %+v", got.Peers[1])
	}
}

func TestRestore_WithoutASC_DoesNotAutoApplyASC(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}
	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.171.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    52011,
		PrivateKey:    validPrivateKey(41),
		Policy:        "none",
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}

	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		wg0, ok := iface["Wireguard0"].(map[string]interface{})
		if !ok {
			continue
		}
		wg, ok := wg0["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		if _, hasASC := wg["asc"]; hasASC {
			t.Fatalf("ASC payload must not be auto-applied when backup ASC is missing")
		}
	}
}

func TestRestore_RejectsEmptyPrivateKey(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()

	s := &Service{settings: store}
	outcomes := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.0.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51820,
		// PrivateKey deliberately empty
	}}, RestoreOptions{})

	if len(outcomes) != 1 || outcomes[0].Action != "failed" {
		t.Fatalf("outcomes: %+v", outcomes)
	}
	if want := "нет приватного ключа сервера, без него сервер не восстановить"; outcomes[0].Error != want {
		t.Fatalf("error %q, want %q", outcomes[0].Error, want)
	}
}

// Причины уходят на экран как есть: по-русски, без имён полей и полных ключей.
func TestRestore_ReasonsForUser(t *testing.T) {
	store := storage.NewSettingsStore(t.TempDir())
	_, _ = store.Load()
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	s := &Service{settings: store, queries: &query.Queries{Interfaces: ifaces, WGServers: query.NewWGServerStore(getter, query.NopLogger(), ifaces)}}
	named, unnamed := validPeerKey(1), validPeerKey(2)
	server := ManagedServerExport{InterfaceName: "Wireguard0", Address: "10.60.0.1", Mask: "255.255.255.0", ListenPort: 51850}

	bad := server
	bad.Peers = []storage.ManagedPeer{
		{TunnelIP: "10.60.0.9/32"},
		{Description: "Телефон", PublicKey: named, TunnelIP: "10.60.0.2/32"},
		{Description: "Телефон", PublicKey: named, TunnelIP: "10.60.0.2/32"},
		{PublicKey: unnamed, TunnelIP: "10.60.0.3"},
		{Description: "Чужой", PublicKey: validPeerKey(3), TunnelIP: "10.61.0.2/32"},
	}
	peers := []string{
		"у одного из клиентов нет публичного ключа",
		"публичный ключ клиента «Телефон» повторяется",
		"адрес 10.60.0.2 у нескольких клиентов",
		"неверный адрес клиента «" + unnamed[:8] + "...»: 10.60.0.3",
		"клиент «Чужой»: адрес 10.61.0.2 не из подсети сервера 10.60.0.0/24",
	}
	if got := s.preflightMergePeers(server, bad); !reflect.DeepEqual(got, peers) {
		t.Errorf("merge:\n%q\nwant\n%q", got, peers)
	}
	noAddr := bad
	noAddr.Peers = append(bad.Peers[:len(bad.Peers):len(bad.Peers)], storage.ManagedPeer{Description: "Пустой", PublicKey: validPeerKey(4)})
	if got, want := s.preflight(context.Background(), noAddr, ""), append(peers, "у клиента «Пустой» нет адреса"); !reflect.DeepEqual(got, want) {
		t.Errorf("create:\n%q\nwant\n%q", got, want)
	}

	first, second, third := server, server, server
	first.PrivateKey, first.Peers = "K", bad.Peers[1:2]
	second.InterfaceName, second.PrivateKey, second.Peers = "Wireguard1", "K", bad.Peers[1:2]
	third.InterfaceName, third.Address, third.ListenPort = "Wireguard2", "10.62.0.1", 51852
	got := s.preflightBatch([]ManagedServerExport{first, second, third, third})
	want := [][]string{
		{"ошибки у других серверов из списка — сначала исправьте их"},
		{
			"у серверов Wireguard0 и Wireguard1 один и тот же приватный ключ",
			"у серверов Wireguard0 и Wireguard1 один и тот же порт 51850",
			"подсеть 10.60.0.0/24 пересекается с подсетью сервера Wireguard0 (10.60.0.0/24)",
			"публичный ключ клиента «Телефон» повторяется: серверы Wireguard0 и Wireguard1",
		},
		{"ошибки у других серверов из списка — сначала исправьте их"},
		{
			"сервер Wireguard2 указан несколько раз",
			"у серверов Wireguard2 и Wireguard2 один и тот же порт 51852",
			"подсеть 10.62.0.0/24 пересекается с подсетью сервера Wireguard2 (10.62.0.0/24)",
		},
	}
	for i, o := range got {
		if !reflect.DeepEqual(o.Conflicts, want[i]) {
			t.Errorf("batch %d:\n%q\nwant\n%q", i, o.Conflicts, want[i])
		}
	}
}

func TestRestore_PreflightDetectsInvalidAddress(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()

	s := &Service{settings: store}
	outcomes := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "not-an-ip",
		Mask:          "255.255.255.0",
		ListenPort:    51820,
		PrivateKey:    validPrivateKey(21),
	}}, RestoreOptions{})

	if outcomes[0].Action != "conflict" {
		t.Fatalf("action: %q, conflicts: %v", outcomes[0].Action, outcomes[0].Conflicts)
	}
	found := false
	for _, c := range outcomes[0].Conflicts {
		if strings.Contains(c, "неверный IP-адрес") {
			found = true
		}
	}
	if !found {
		t.Errorf("conflicts: %v (expected invalid-IP reason)", outcomes[0].Conflicts)
	}
}

func TestRestore_InternetOnly_PersistsNATStaticWANs(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	_, _ = store.Load()

	// PPPoE0 — выход static NAT: ссылка на него подтверждается списком (F546).
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: false}, "PPPoE0": {Present: true, Address: "100.64.0.2"}}}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	queries := &query.Queries{
		Interfaces:    ifaces,
		WGServers:     query.NewWGServerStore(getter, query.NopLogger(), ifaces),
		Peers:         query.NewPeerStore(query.NopLogger(), ifaces),
		RunningConfig: query.NewRunningConfigStore(getter, query.NopLogger()),
	}

	// Wire a Routes store that reports PPPoE0 as the default gateway.
	routeGetter := query.NewFakeGetter()
	routeGetter.SetJSON("/show/ip/route", `[{"destination":"0.0.0.0/0","gateway":"1.2.3.4","interface":"PPPoE0"}]`)
	queries.Routes = query.NewRouteStore(routeGetter, query.NopLogger())

	poster := &fakePoster{onPost: getter.applyPost}
	s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}

	out := s.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard0",
		Address:       "10.180.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    52020,
		PrivateKey:    validPrivateKey(51),
		NATMode:       "internet-only",
		NATStaticWAN:  "", // empty — must be filled in from live exits
	}}, RestoreOptions{})

	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}

	got, ok := store.GetManagedServerByID("Wireguard0")
	if !ok {
		t.Fatalf("server not persisted to storage")
	}
	if got.NATMode != "internet-only" {
		t.Errorf("storage NATMode: got %q, want internet-only", got.NATMode)
	}
	if !reflect.DeepEqual(got.NATStaticWANs, []string{"PPPoE0"}) {
		t.Errorf("storage NATStaticWANs: got %v, want [PPPoE0]", got.NATStaticWANs)
	}
	if got.NATStaticWAN != "" {
		t.Errorf("legacy NATStaticWAN must be cleared, got %q", got.NATStaticWAN)
	}
}

// Сбой чтения живого слота — ошибка восстановления сервера, а не «слот занят
// другим сервером»: ложный конфликт уводил в перенумерацию живого сервера.
func TestRestore_LiveReadFailureIsErrorNotConflict(t *testing.T) {
	for _, tc := range []struct {
		name         string
		rcErr, ifErr error
	}{
		{"rc", errors.New("rci down"), nil},
		{"interfaces", nil, errors.New("rci down")},
	} {
		t.Run(tc.name, func(t *testing.T) {
			store := storage.NewSettingsStore(t.TempDir())
			_, _ = store.Load()
			priv := validPrivateKey(61)
			_ = store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard0", Address: "10.64.0.1", Mask: "255.255.255.0", ListenPort: 51854, PrivateKey: priv, Policy: "none"})
			getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{"Wireguard0": {Present: true, Address: "10.64.0.1", Mask: "255.255.255.0", PublicKey: mustDerivePublicKey(t, priv)}}, rcErr: tc.rcErr, ifErr: tc.ifErr}
			ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
			queries := &query.Queries{Interfaces: ifaces, WGServers: query.NewWGServerStore(getter, query.NopLogger(), ifaces)}
			poster := &fakePoster{onPost: getter.applyPost}
			s := &Service{settings: store, transport: poster, queries: queries, commands: testCommands(poster, queries), log: slog.New(slog.NewTextHandler(io.Discard, nil))}
			out := s.Restore(context.Background(), []ManagedServerExport{{InterfaceName: "Wireguard0", Address: "10.64.0.1", Mask: "255.255.255.0", ListenPort: 51854, PrivateKey: priv, Policy: "none"}}, RestoreOptions{AllowRenumber: true})
			if len(out) != 1 || out[0].Action != "failed" || !strings.Contains(out[0].Error, "не удалось прочитать конфигурацию Wireguard0") {
				t.Fatalf("outcomes: %+v", out)
			}
			if len(poster.posts) != 0 {
				t.Fatalf("RCI после сбоя чтения: %v", poster.posts)
			}
		})
	}
}

// Интерфейса нет — прежнее поведение: слот свободен, без ошибки, даже если
// чтение rc сломано (до него дело не доходит).
func TestLiveInterfaceIdentity_AbsentIsNotError(t *testing.T) {
	getter := &restoreLiveGetter{live: map[string]restoreLiveEntry{}, rcErr: errors.New("rci down")}
	ifaces := query.NewInterfaceStoreWithTTL(getter, query.NopLogger(), 0, 0)
	s := &Service{queries: &query.Queries{Interfaces: ifaces, WGServers: query.NewWGServerStore(getter, query.NopLogger(), ifaces)}}
	exists, same, err := s.liveInterfaceIdentity(context.Background(), ManagedServerExport{InterfaceName: "Wireguard0", PrivateKey: validPrivateKey(62)})
	if exists || same || err != nil {
		t.Fatalf("exists=%v same=%v err=%v", exists, same, err)
	}
}

// Файл бэкапа с другого роутера: выхода из natStaticWans, LAN-сегмента и
// свободной сети может не быть — сервер поднимается с тем, что есть, итог
// называет остальное.
func TestRestore_BackupFromOtherRouter(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	sim := newSimRouter(t, fg, poster, `[]`)
	setRunningConfig(fg, "interface Wireguard2", "    ip global 32000", "!")
	k1, k2 := validPeerKey(71), validPeerKey(72)
	out := svc.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard5", Address: "10.77.0.1", Mask: "255.255.255.0", ListenPort: 51825,
		PrivateKey: validPrivateKey(9), Policy: "none", ASC: ascDisabled,
		NATMode:       "internet-only",
		NATStaticWANs: []string{"PPPoE0", "Bridge1"}, // первого нет, второй здесь не выход
		LANSegments:   []string{"Bridge0", "Bridge9"},
		Peers: []storage.ManagedPeer{
			{PublicKey: k1, Description: "телефон", TunnelIP: "10.77.0.2/32", Enabled: true, ClientAllowedIPs: "10.77.0.0/24,fd00::/8"},
			{PublicKey: k2, Description: "дача", TunnelIP: "10.77.0.3/32", Enabled: true, ClientAllowedIPs: "10.77.0.0/24\nPostUp = id",
				RemoteSubnets: []string{"172.16.5.0/24", "192.168.90.0/24"}}, // первая занята сервером Wireguard0
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "created" {
		t.Fatalf("outcomes: %+v", out)
	}
	for _, want := range []string{"Bridge9", "«дача»", "AllowedIPs"} {
		if !strings.Contains(out[0].Warning, want) {
			t.Errorf("итог не называет %q: %q", want, out[0].Warning)
		}
	}
	for _, not := range []string{"Bridge0", "«телефон»", "обфускации"} {
		if strings.Contains(out[0].Warning, not) {
			t.Errorf("итог зря называет %q: %q", not, out[0].Warning)
		}
	}

	var static []string
	for _, p := range postsJSON(poster) {
		if strings.Contains(p, `"static"`) {
			static = append(static, p)
		}
	}
	if want := `{"ip":{"static":{"interface":"Wireguard5","to-interface":"Wireguard2"}}}`; len(static) != 1 || static[0] != want {
		t.Errorf("static NAT: %q, нужно одно правило %s", static, want)
	}
	if allow, _ := sim.state("Wireguard5", k2, ""); !reflect.DeepEqual(allow, []string{"10.77.0.3/255.255.255.255", "192.168.90.0/255.255.255.0"}) {
		t.Errorf("allow-ips пира: %v", allow)
	}
	if acl := strings.Join(aclParses(poster), "\n"); !strings.Contains(acl, "AWGM_Wireguard5 permit ip 10.77.0.0 255.255.255.0 "+segBr0) {
		t.Errorf("доступ к сегменту не открыт: %q", acl)
	}

	sv, _ := store.GetManagedServerByID("Wireguard5")
	if sv.NATMode != "internet-only" || sv.NATEnabled || !reflect.DeepEqual(sv.NATStaticWANs, []string{"Wireguard2"}) ||
		!reflect.DeepEqual(sv.LANSegments, []string{"Bridge0"}) {
		t.Errorf("запись: %+v", sv)
	}
	if sv.Peers[0].ClientAllowedIPs != "10.77.0.0/24, fd00::/8" || sv.Peers[1].ClientAllowedIPs != "" ||
		!reflect.DeepEqual(sv.Peers[1].RemoteSubnets, []string{"192.168.90.0/24"}) {
		t.Errorf("пиры: %+v", sv.Peers)
	}
}

// Мерж трогает только добавленных пиров: сети бывшего пира, которых нет в
// записи, — не потеря восстановления.
func TestRestore_MergeNamesOnlyAddedPeers(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	newSimRouter(t, fg, poster, `[]`)
	priv, old, added := validPrivateKey(58), validPeerKey(60), validPeerKey(61)
	if err := store.UpdateManagedServer("Wireguard1", func(sv *storage.ManagedServer) error {
		sv.PrivateKey = priv
		sv.Peers = []storage.ManagedPeer{{PublicKey: old, TunnelIP: "10.66.66.2/32", Enabled: true}}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	setListPublicKey(t, fg, "Wireguard1", mustDerivePublicKey(t, priv))
	out := svc.Restore(context.Background(), []ManagedServerExport{{
		InterfaceName: "Wireguard1", Address: "10.66.66.1", Mask: "255.255.255.0", ListenPort: 51821, PrivateKey: priv, Policy: "none",
		Peers: []storage.ManagedPeer{
			{PublicKey: old, Description: "старый", TunnelIP: "10.66.66.2/32", RemoteSubnets: []string{"192.168.90.0/24"}},
			{PublicKey: added, Description: "новый", TunnelIP: "10.66.66.3/32", RemoteSubnets: []string{"172.16.5.0/24"}},
		},
	}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "merged" || !strings.Contains(out[0].Warning, "«новый»") || strings.Contains(out[0].Warning, "«старый»") {
		t.Fatalf("outcomes: %+v", out)
	}
}

// Старый файл без natMode: режим — по natEnabled, static NAT не ставится.
func TestRestore_OldBackupNATFromEnabledFlag(t *testing.T) {
	for enabled, want := range map[bool]struct{ mode, cmd string }{
		true:  {"full", `{"ip":{"nat":{"interface":"Wireguard5"}}}`},
		false: {"none", `{"ip":{"nat":[{"interface":"Wireguard5","no":true}]}}`},
	} {
		svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
		newSimRouter(t, fg, poster, `[]`)
		out := svc.Restore(context.Background(), []ManagedServerExport{{InterfaceName: "Wireguard5", Address: "10.77.0.1", Mask: "255.255.255.0",
			ListenPort: 51825, PrivateKey: validPrivateKey(9), Policy: "none", ASC: ascDisabled, NATEnabled: enabled}}, RestoreOptions{})
		if len(out) != 1 || out[0].Action != "created" || out[0].Warning != "" {
			t.Fatalf("natEnabled=%v: %+v", enabled, out)
		}
		posts := strings.Join(postsJSON(poster), "\n")
		if sv, _ := store.GetManagedServerByID("Wireguard5"); sv.NATMode != want.mode || !strings.Contains(posts, want.cmd) || strings.Contains(posts, `"static"`) {
			t.Errorf("natEnabled=%v: режим %q, команды:\n%s", enabled, sv.NATMode, posts)
		}
	}
}

// Режим NAT в файле неизвестен — отказ до первой команды на роутер.
func TestRestore_UnknownNATModeRefusedBeforeRCI(t *testing.T) {
	svc, store, poster, fg := newPeerSubnetTestService(t, `[]`)
	newSimRouter(t, fg, poster, `[]`)
	out := svc.Restore(context.Background(), []ManagedServerExport{{InterfaceName: "Wireguard5", Address: "10.77.0.1", Mask: "255.255.255.0",
		ListenPort: 51825, PrivateKey: validPrivateKey(9), Policy: "none", NATMode: "bogus"}}, RestoreOptions{})
	if len(out) != 1 || out[0].Action != "conflict" || len(out[0].Conflicts) != 1 || !strings.Contains(out[0].Conflicts[0], "bogus") {
		t.Fatalf("outcomes: %+v", out)
	}
	if _, ok := store.GetManagedServerByID("Wireguard5"); ok || len(postsJSON(poster)) != 0 {
		t.Errorf("до отказа ушли команды: %v", postsJSON(poster))
	}
}
