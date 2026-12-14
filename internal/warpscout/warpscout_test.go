package warpscout

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/httpclient"
)

// ── фейки ────────────────────────────────────────────────────────

type plainCipher struct{}

func (plainCipher) Encrypt(s string) (string, error) { return "enc:" + s, nil }
func (plainCipher) Decrypt(s string) (string, error) {
	if !strings.HasPrefix(s, "enc:") {
		return "", errors.New("bad")
	}
	return strings.TrimPrefix(s, "enc:"), nil
}

type fakeRunner struct {
	mu     sync.Mutex
	hits   []Hit
	calls  []ScanParams
	runErr error
}

func (r *fakeRunner) Available() (string, bool) { return "/fake", true }
func (r *fakeRunner) Run(ctx context.Context, p ScanParams, on func(EngineEvent)) error {
	r.mu.Lock()
	r.calls = append(r.calls, p)
	hits := append([]Hit(nil), r.hits...)
	r.mu.Unlock()
	on(EngineEvent{Type: "start", Total: 10})
	for _, h := range hits {
		on(EngineEvent{Type: "hit", Endpoint: h.Endpoint, PingMs: h.PingMs, Colo: h.Colo, Loc: h.Loc, Warp: "on"})
	}
	on(EngineEvent{Type: "done", Scanned: 10, Hits: len(hits)})
	return r.runErr
}

type fakeTunnels struct {
	mu            sync.Mutex
	refs          map[string]*TunnelRef
	swaps         []string
	swapOpts      []SwapOptions
	renames       []string
	created       []string
	createdOpts   []CreateOptions
	getErr        error
	listErr       error
	listCalls     int
	listKeysCalls int
	createErr     error
	onSwap        func(r *TunnelRef)
	onCreate      func(r *TunnelRef)
	beforeCreate  func() // барьер до создания: f.mu не держит, список туннелей доступен
}

func key(m TargetMode, id string) string { return string(m) + "/" + id }

func (f *fakeTunnels) List(context.Context) ([]TunnelRef, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.listCalls++
	if f.listErr != nil {
		return nil, f.listErr
	}
	var out []TunnelRef
	for _, r := range f.refs {
		out = append(out, *r)
	}
	return out, nil
}

func (f *fakeTunnels) ListKeys(context.Context) ([]TunnelKeyRef, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.listKeysCalls++
	if f.listErr != nil {
		return nil, f.listErr
	}
	var out []TunnelKeyRef
	for _, r := range f.refs {
		out = append(out, TunnelKeyRef{
			Mode:           r.Mode,
			ID:             r.ID,
			Name:           r.Name,
			LocalPublicKey: r.LocalPublicKey,
			Protected:      r.Protected,
		})
	}
	return out, nil
}

func (f *fakeTunnels) ListCount() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.listCalls
}

func (f *fakeTunnels) ResetListCount() {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.listCalls = 0
}

func (f *fakeTunnels) ListKeysCount() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.listKeysCalls
}

func (f *fakeTunnels) ResetListKeysCount() {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.listKeysCalls = 0
}

func (f *fakeTunnels) Get(_ context.Context, m TargetMode, id string) (*TunnelRef, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.getErr != nil {
		return nil, f.getErr
	}
	r, ok := f.refs[key(m, id)]
	if !ok {
		return nil, errors.New("нет")
	}
	c := *r
	return &c, nil
}

func (f *fakeTunnels) Create(_ context.Context, m TargetMode, name, conf string, opts CreateOptions) (*TunnelRef, error) {
	if f.beforeCreate != nil {
		f.beforeCreate()
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.createErr != nil {
		return nil, f.createErr
	}
	id := "new" + string(rune('0'+len(f.created)))
	f.created = append(f.created, conf)
	f.createdOpts = append(f.createdOpts, opts)
	r := &TunnelRef{Mode: m, ID: id, Name: name, Iface: "nwg9", IsWarp: true, Running: true}
	f.refs[key(m, id)] = r
	if f.onCreate != nil {
		f.onCreate(r)
	}
	c := *r
	return &c, nil
}

func (f *fakeTunnels) SwapEndpoint(_ context.Context, m TargetMode, id, ep string, opts SwapOptions) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	r, ok := f.refs[key(m, id)]
	if !ok {
		return errors.New("нет")
	}
	r.Endpoint = ep
	f.swaps = append(f.swaps, ep)
	f.swapOpts = append(f.swapOpts, opts)
	if f.onSwap != nil {
		f.onSwap(r)
	}
	return nil
}

func (f *fakeTunnels) Rename(_ context.Context, m TargetMode, id, name string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	r, ok := f.refs[key(m, id)]
	if !ok {
		return errors.New("нет")
	}
	r.Name = name
	f.renames = append(f.renames, name)
	return nil
}

type fakeProber struct {
	mu    sync.Mutex
	queue []TraceResult
	def   TraceResult
	err   error
}

func (p *fakeProber) Trace(context.Context, string) (TraceResult, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.err != nil {
		return TraceResult{}, p.err
	}
	if len(p.queue) > 0 {
		t := p.queue[0]
		p.queue = p.queue[1:]
		return t, nil
	}
	return p.def, nil
}

// fakeWarpAPI — подмена API Cloudflare: каждая регистрация получает свой id,
// удаления запоминаются. Создание туннеля теперь регистрирует учётную запись,
// поэтому подмена нужна каждому тесту сервиса.
type fakeWarpAPI struct {
	srv        *httptest.Server
	mu         sync.Mutex
	registered int
	deleted    []string
	licensed   []string
}

func newFakeWarpAPI(t *testing.T) *fakeWarpAPI {
	t.Helper()
	a := &fakeWarpAPI{}
	a.srv = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		a.mu.Lock()
		defer a.mu.Unlock()
		switch {
		case r.Method == http.MethodPost:
			a.registered++
			fmt.Fprintf(w, `{"id":"dev-%d","token":"tok-%d","account":{"account_type":"free"},`+
				`"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.2"}}}}`,
				a.registered, a.registered, WarpPeerPublicKey)
		case r.Method == http.MethodDelete:
			a.deleted = append(a.deleted, strings.TrimPrefix(r.URL.Path, "/reg/"))
			_, _ = w.Write([]byte(`{}`))
		case r.Method == http.MethodPut:
			a.licensed = append(a.licensed, r.URL.Path)
			_, _ = w.Write([]byte(`{}`))
		default:
			_, _ = w.Write([]byte(`{"account_type":"limited","warp_plus":true,"warp_enabled":true}`))
		}
	}))
	t.Cleanup(a.srv.Close)
	// Тест, уже поставивший свою подмену API, сохраняет её: иначе его
	// сервер остался бы без запросов, а тест — зелёным вхолостую.
	if cfAPIBase == apiBase {
		origAlt := cfAPIBaseAlt
		cfAPIBase = a.srv.URL
		cfAPIBaseAlt = ""
		t.Cleanup(func() {
			cfAPIBase = apiBase
			cfAPIBaseAlt = origAlt
		})
	}
	return a
}

// testAPIs — подмена API, выданная тесту в newTestService.
var testAPIs sync.Map

func apiOf(t *testing.T) *fakeWarpAPI {
	t.Helper()
	v, ok := testAPIs.Load(t)
	if !ok {
		t.Fatal("подмена API не создана")
	}
	return v.(*fakeWarpAPI)
}

// waitDeleted ждёт фонового снятия регистраций.
func (a *fakeWarpAPI) waitDeleted(t *testing.T, want int) []string {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		_, deleted := a.counts()
		if len(deleted) >= want || time.Now().After(deadline) {
			return deleted
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func (a *fakeWarpAPI) counts() (registered int, deleted []string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.registered, append([]string(nil), a.deleted...)
}

func newTestService(t *testing.T) (*Service, *fakeRunner, *fakeTunnels, *fakeProber) {
	t.Helper()
	colorecheckDelay, verifyAfterSwap, verifyRetryDelay = 0, 0, time.Millisecond
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if err := st.SetAccount(&Account{ID: "a1", Token: "tok", PrivateKey: "cHJpdg==", PublicKey: "pub",
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", ClientID: "AQID"}); err != nil {
		t.Fatal(err)
	}
	api := newFakeWarpAPI(t)
	testAPIs.Store(t, api)
	t.Cleanup(func() { testAPIs.Delete(t) })
	r := &fakeRunner{}
	tun := &fakeTunnels{refs: map[string]*TunnelRef{
		key(TargetNative, "awg10"): {Mode: TargetNative, ID: "awg10", Name: "WARP", Iface: "nwg1",
			Endpoint: "162.159.192.1:2408", IsWarp: true, Running: true},
		key(TargetSystem, "Wireguard2"): {Mode: TargetSystem, ID: "Wireguard2", Name: "AWGM", Protected: true,
			ProtectReason: "сервер"},
		key(TargetKernel, "awg0"): {Mode: TargetKernel, ID: "awg0", Name: "home", IsWarp: false, Running: true},
	}}
	pr := &fakeProber{def: TraceResult{Colo: "HEL", Loc: "FI", Warp: "on"}}
	s := New(Deps{Store: st, Runner: r, Tunnels: tun, Prober: pr,
		HTTP: func(string) (*http.Client, error) { return api.srv.Client(), nil },
		WAN:  func(context.Context) (string, bool) { return "eth3", true }})
	t.Cleanup(s.Stop)
	return s, r, tun, pr
}

func testProfile() Profile {
	return normalizeProfile(Profile{ID: "p1", Name: "WARP", Enabled: true, TargetMode: TargetNative,
		TargetID: "awg10", Filters: DefaultFilters()})
}

// ── тесты ────────────────────────────────────────────────────────

func TestStore_AccountEncryptedRoundTrip(t *testing.T) {
	dir := t.TempDir()
	st, _ := NewStore(dir, plainCipher{})
	if err := st.SetAccount(&Account{ID: "x", Token: "secret-token", PrivateKey: "secret-pk"}); err != nil {
		t.Fatal(err)
	}
	st2, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	a := st2.Account()
	if a == nil || a.Token != "secret-token" || a.PrivateKey != "secret-pk" {
		t.Fatalf("учётка не восстановилась: %+v", a)
	}
	if st2.state.Account.TokenCipher != "enc:secret-token" {
		t.Fatal("токен лежит на диске в открытом виде")
	}
}

func TestNormalizeConfig_SingleModeKeepsOnlyActive(t *testing.T) {
	c := normalizeConfig(Config{ProfileMode: ProfileModeSingle, ActiveProfileID: "b", Profiles: []Profile{
		{ID: "a", Enabled: true}, {ID: "b", Enabled: true}, {ID: "c", Enabled: true}}})
	for _, p := range c.Profiles {
		if p.Enabled != (p.ID == "b") {
			t.Fatalf("в single-режиме включён лишний профиль: %+v", c.Profiles)
		}
	}
	m := normalizeConfig(Config{ProfileMode: ProfileModeMulti, Profiles: []Profile{{ID: "a", Enabled: true}, {ID: "b", Enabled: true}}})
	if !m.Profiles[0].Enabled || !m.Profiles[1].Enabled {
		t.Fatal("multi-режим не должен выключать профили")
	}
}

func TestCPSToRaw(t *testing.T) {
	raw, err := CPSToRaw("<b 0xc0ffee><r 4><rd 3><t>")
	if err != nil {
		t.Fatal(err)
	}
	if len(raw) != 3+4+3+4 || hex.EncodeToString(raw[:3]) != "c0ffee" {
		t.Fatalf("неверная развёртка: %x", raw)
	}
	for _, c := range raw[7:10] {
		if c < '0' || c > '9' {
			t.Fatalf("<rd> дал не цифру: %q", c)
		}
	}
	if _, err := CPSToRaw("<zz 1>"); err == nil {
		t.Fatal("неизвестный тег должен отвергаться")
	}
}

func TestBuildConf_WarpSafeAWG(t *testing.T) {
	a := &Account{PrivateKey: "PK", AddressV4: "172.16.0.2", PeerPublicKey: WarpPeerPublicKey}
	conf := BuildConf(a, AWGParams{Jc: 4, Jmin: 40, Jmax: 70, I1: "<b 0x01>"}, ProtocolAWG, "1.2.3.4:2408")
	for _, want := range []string{"Address = 172.16.0.2/32", "Jc = 4", "S1 = 0", "S2 = 0", "H1 = 1", "H4 = 4", "I1 = <b 0x01>", "Endpoint = 1.2.3.4:2408", "MTU = 1280"} {
		if !strings.Contains(conf, want) {
			t.Fatalf("в конфиге нет %q:\n%s", want, conf)
		}
	}
	wg := BuildConf(a, AWGParams{Jc: 4}, ProtocolWG, "1.2.3.4:2408")
	if strings.Contains(wg, "Jc") || strings.Contains(wg, "H1") {
		t.Fatal("WG-конфиг не должен нести параметры AWG")
	}
}

func TestParseTrace(t *testing.T) {
	tr := ParseTrace("fl=1\nh=cp.cloudflare.com\nip=1.2.3.4\ncolo=dme\nloc=RU\nwarp=on\n")
	if tr.Colo != "DME" || tr.Loc != "RU" || tr.Warp != "on" || tr.IP != "1.2.3.4" {
		t.Fatalf("разбор trace: %+v", tr)
	}
}

func TestWatchdog_DMEPolymorphTriggersSwap(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	r.hits = []Hit{{Endpoint: "188.114.97.5:4500", PingMs: 80, Colo: "WAW", Loc: "PL"},
		{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
	// Два подряд DME (проверка + подтверждение), затем HEL после подмены.
	pr.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	p := testProfile()
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	cfg.ActiveProfileID = p.ID
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}
	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)

	if len(tun.swaps) != 1 || tun.swaps[0] != "188.114.96.9:2408" {
		t.Fatalf("ожидалась подмена на самый быстрый узел, swaps=%v", tun.swaps)
	}
	if len(tun.renames) != 1 || tun.renames[0] != "WARP HEL" {
		t.Fatalf("туннель должен переименоваться под новый colo HEL, renames=%v", tun.renames)
	}
	call := r.calls[0]
	if len(call.ExcludeEndpoints) != 1 || call.ExcludeEndpoints[0] != "162.159.192.1:2408" {
		t.Fatalf("скан должен исключать текущий endpoint: %v", call.ExcludeEndpoints)
	}
	if call.Ifname != "eth3" || call.MaxHits != swapScanMaxHits || call.Reserved != [3]int{0, 0, 0} {
		t.Fatalf("параметры скана: ifname=%q maxHits=%d reserved=%v", call.Ifname, call.MaxHits, call.Reserved)
	}
	h := s.d.Store.History()
	if len(h) != 1 || !h[0].OK || h[0].NewEndpoint != "188.114.96.9:2408" {
		t.Fatalf("журнал автоподмен: %+v", h)
	}
	if !st.nextSwap.After(time.Now()) {
		t.Fatal("после подмены должен действовать cooldown")
	}
	// Повторный DME во время cooldown не запускает новый скан.
	pr.queue = []TraceResult{{Colo: "DME"}, {Colo: "DME"}}
	s.checkOnce(context.Background(), p, st)
	if len(r.calls) != 1 {
		t.Fatal("скан во время cooldown")
	}
}

func TestWatchdog_SingleFlapIsNotSwapped(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40}}
	pr.queue = []TraceResult{{Colo: "DME", Warp: "on"}} // второй запрос вернёт HEL
	s.checkOnce(context.Background(), testProfile(), &watcherState{})
	if len(tun.swaps) != 0 || len(r.calls) != 0 {
		t.Fatal("единичный всплеск DME не должен вызывать подмену")
	}
}

func TestWatchdog_TimeoutNeedsThreshold(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40}}
	pr.err = errors.New("timeout")
	p := testProfile() // FailThreshold = 2
	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 0 {
		t.Fatal("одна ошибка не должна вызывать подмену")
	}
	pr.mu.Lock()
	pr.err = nil
	pr.mu.Unlock()
	pr.err = errors.New("timeout")
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 1 {
		t.Fatalf("после порога ожидалась подмена, swaps=%v", tun.swaps)
	}
}

func TestWatchdog_WANDownNoAction(t *testing.T) {
	s, r, _, pr := newTestService(t)
	s.d.WAN = func(context.Context) (string, bool) { return "", false }
	pr.err = errors.New("timeout")
	st := &watcherState{fails: 5}
	s.checkOnce(context.Background(), testProfile(), st)
	if len(r.calls) != 0 || st.fails != 0 {
		t.Fatal("при упавшем WAN автопилот не должен сканировать")
	}
}

func TestWatchdog_NoHitsBackoff(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	pr.queue = []TraceResult{{Colo: "DME"}, {Colo: "DME"}}
	st := &watcherState{}
	s.checkOnce(context.Background(), testProfile(), st)
	if len(r.calls) != 1 || len(tun.swaps) != 0 {
		t.Fatal("ожидался скан без подмены")
	}
	if d := time.Until(st.nextSwap); d < 50*time.Second {
		t.Fatalf("ожидался backoff ≥1 мин, получили %s", d)
	}
	ws := s.State().Watch
	_ = ws
}

func TestWatchdog_RefusesProtectedAndForeign(t *testing.T) {
	s, r, _, pr := newTestService(t)
	pr.err = errors.New("timeout")
	for _, p := range []Profile{
		{ID: "x", TargetMode: TargetSystem, TargetID: "Wireguard2", FailThreshold: 1, Filters: DefaultFilters()},
		{ID: "y", TargetMode: TargetKernel, TargetID: "awg0", FailThreshold: 1, Filters: DefaultFilters()},
	} {
		s.checkOnce(context.Background(), p, &watcherState{fails: 10})
	}
	if len(r.calls) != 0 {
		t.Fatal("автопилот тронул защищённый или не-WARP туннель")
	}
	states := map[string]string{}
	s.mu.Lock()
	for id, ws := range s.watch {
		states[id] = ws.State
	}
	s.mu.Unlock()
	if states["x"] != WatchProtected || states["y"] != WatchNotWarp {
		t.Fatalf("состояния: %v", states)
	}
}

func TestSaveConfig_Validation(t *testing.T) {
	s, _, _, _ := newTestService(t)
	ctx := context.Background()
	bad := []Config{
		{ProfileMode: ProfileModeMulti, Profiles: []Profile{{Name: "a", Enabled: true, TargetMode: TargetSystem, TargetID: "Wireguard2"}}},
		{ProfileMode: ProfileModeMulti, Profiles: []Profile{{Name: "a", Enabled: true, TargetMode: TargetKernel, TargetID: "awg0"}}},
		{ProfileMode: ProfileModeMulti, Profiles: []Profile{
			{Name: "a", Enabled: true, TargetMode: TargetNative, TargetID: "awg10"},
			{Name: "b", Enabled: true, TargetMode: TargetNative, TargetID: "awg10"}}},
		{ProfileMode: ProfileModeMulti, Profiles: []Profile{{Name: "a", Enabled: true, TargetMode: "bogus", TargetID: "x"}}},
		{ProfileMode: ProfileModeMulti, Profiles: []Profile{{Name: "a", Enabled: true, TargetMode: TargetKernel, TargetID: "awg10", Filters: Filters{Protocol: ProtocolMasque}}}},
	}
	for i, c := range bad {
		if _, err := s.SaveConfig(ctx, c); err == nil {
			t.Fatalf("конфиг %d должен быть отвергнут", i)
		}
	}
	good, err := s.SaveConfig(ctx, Config{ProfileMode: ProfileModeMulti, AWG: AWGParams{SignatureProfile: "none"},
		Profiles: []Profile{{Name: "a", Enabled: false, TargetMode: TargetNative, TargetID: "awg10"}}})
	if err != nil {
		t.Fatal(err)
	}
	if good.Profiles[0].ID == "" {
		t.Fatal("профилю не выдан id")
	}
}

func TestApply_CreateWithAutopilotSingleMode(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	_, _ = s.SaveConfig(context.Background(), Config{ProfileMode: ProfileModeSingle, AWG: AWGParams{SignatureProfile: "dns", Jc: 4, Jmin: 40, Jmax: 70}})
	res, err := s.Apply(context.Background(), ApplyRequest{Action: "create", Endpoint: "188.114.96.9:2408",
		Mode: TargetKernel, Name: "WARP-FI", EnableAutopilot: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(tun.created) != 1 || !strings.Contains(tun.created[0], "Endpoint = 188.114.96.9:2408") || !strings.Contains(tun.created[0], "I1 = <") {
		t.Fatalf("конфиг нового туннеля: %v", tun.created)
	}
	cfg := s.d.Store.Config()
	if cfg.ActiveProfileID != res.ProfileID || len(cfg.Profiles) != 1 || !cfg.Profiles[0].Enabled {
		t.Fatalf("профиль автопилота: %+v", cfg)
	}
	if _, err := s.Apply(context.Background(), ApplyRequest{Action: "swap", Endpoint: "1.1.1.1:2408", Mode: TargetSystem, TargetID: "Wireguard2"}); !errors.Is(err, ErrProtected) {
		t.Fatalf("подмена на защищённом интерфейсе должна отвергаться, err=%v", err)
	}
}

func TestManualScan_CollectsSortedHits(t *testing.T) {
	s, r, _, _ := newTestService(t)
	r.hits = []Hit{{Endpoint: "a:1", PingMs: 90}, {Endpoint: "b:2", PingMs: 30}}
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for s.State().Scan.Running && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	sc := s.State().Scan
	if sc.Running || len(sc.Hits) != 2 || sc.Hits[0].Endpoint != "b:2" {
		t.Fatalf("итог скана: %+v", sc)
	}
	if r.calls[0].AWG.Jc != 0 {
		t.Fatal("протокол wg не должен слать мусорные пакеты")
	}
}

func TestWatchdog_PostSwapTunnelStoppedOrGetError(t *testing.T) {
	t.Run("stopped_after_swap", func(t *testing.T) {
		s, r, tun, pr := newTestService(t)
		r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
		pr.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
		tun.onSwap = func(ref *TunnelRef) { ref.Running = false }

		p := testProfile()
		st := &watcherState{}
		s.checkOnce(context.Background(), p, st)

		if len(tun.swaps) != 1 {
			t.Fatalf("ожидалась попытка подмены, swaps=%v", tun.swaps)
		}
		h := s.d.Store.History()
		if len(h) != 1 || h[0].OK || !strings.Contains(h[0].Error, "выключен") {
			t.Fatalf("выключенный после подмены туннель не должен считаться успехом: %+v", h)
		}
		if d := time.Until(st.nextSwap); d < 50*time.Second {
			t.Fatalf("после провала проверки ожидалась пауза ≥1 мин, получили %s", d)
		}
		s.mu.Lock()
		ws := *s.watch[p.ID]
		s.mu.Unlock()
		if ws.State != WatchDegraded {
			t.Fatalf("ожидалось состояние %s, получили %s", WatchDegraded, ws.State)
		}
	})

	t.Run("get_error_after_swap", func(t *testing.T) {
		s, r, tun, pr := newTestService(t)
		r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
		pr.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
		tun.onSwap = func(*TunnelRef) { tun.getErr = errors.New("ndms unavailable") }

		p := testProfile()
		st := &watcherState{}
		s.checkOnce(context.Background(), p, st)

		h := s.d.Store.History()
		if len(h) != 1 || h[0].OK || !strings.Contains(h[0].Error, "ndms unavailable") {
			t.Fatalf("ошибка Get после подмены не должна маскироваться под успех: %+v", h)
		}
		if d := time.Until(st.nextSwap); d < 50*time.Second {
			t.Fatalf("после ошибки Get ожидалась пауза ≥1 мин, получили %s", d)
		}
		s.mu.Lock()
		ws := *s.watch[p.ID]
		s.mu.Unlock()
		if ws.State != WatchDegraded {
			t.Fatalf("ожидалось состояние %s, получили %s", WatchDegraded, ws.State)
		}
	})
}

func TestWatchdog_MaxRTTEnforced(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 35, Colo: "HEL", Loc: "FI"}}

	p := testProfile()
	p.Filters.MaxRTTMs = 50 // FailThreshold = 2 по умолчанию
	st := &watcherState{}

	// В пределах лимита (ровно 50 мс) — узел исправен.
	pr.queue = []TraceResult{{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 50}}
	s.checkOnce(context.Background(), p, st)
	if st.fails != 0 || len(tun.swaps) != 0 {
		t.Fatalf("50 мс при лимите 50 мс должен проходить: fails=%d swaps=%v", st.fails, tun.swaps)
	}

	// Первое превышение (500 мс > 50 мс) — деградация, но до порога без подмены.
	pr.queue = []TraceResult{{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 500}}
	s.checkOnce(context.Background(), p, st)
	if st.fails != 1 || len(tun.swaps) != 0 {
		t.Fatalf("первое превышение RTT должно увеличить счётчик сбоев без подмены: fails=%d swaps=%v", st.fails, tun.swaps)
	}

	// Второе превышение достигает порога → подмена + контрольный trace 35 мс → успех и cooldown.
	pr.queue = []TraceResult{
		{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 500},
		{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 35},
	}
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 1 || tun.swaps[0] != "188.114.96.9:2408" {
		t.Fatalf("ожидалась подмена при устойчивом превышении RTT: swaps=%v", tun.swaps)
	}
	h := s.d.Store.History()
	if len(h) != 1 || !h[0].OK {
		t.Fatalf("подмена на быстрый узел должна быть успешной: %+v", h)
	}
	if !st.nextSwap.After(time.Now()) {
		t.Fatal("после успешной подмены должен действовать cooldown")
	}
}

// Сканер находит узлы, а контрольная проверка после подмены стабильно не
// проходит: без паузы автопилот сканировал бы и переписывал endpoint на
// каждом круге. Пауза растёт по backoffSteps и сбрасывается успешной проверкой.
func TestWatchdog_PostSwapVerifyFailsBacksOff(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 35, Colo: "HEL", Loc: "FI"}}

	p := testProfile()
	p.Filters.MaxRTTMs = 50
	p.FailThreshold = 1
	st := &watcherState{}

	// И до, и после подмены реальная задержка в туннеле 500 мс > 50 мс.
	pr.def = TraceResult{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 500}
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 1 {
		t.Fatalf("ожидалась подмена, swaps=%v", tun.swaps)
	}
	h := s.d.Store.History()
	if len(h) != 1 || h[0].OK || !strings.Contains(h[0].Error, "500") {
		t.Fatalf("превышение RTT после подмены должно провалить проверку: %+v", h)
	}
	if d := time.Until(st.nextSwap); d < 50*time.Second || d > 70*time.Second {
		t.Fatalf("после первого провала ожидалась пауза 1 мин, получили %s", d)
	}

	// Пока пауза не истекла — ни скана, ни подмены.
	s.checkOnce(context.Background(), p, st)
	if len(r.calls) != 1 || len(tun.swaps) != 1 {
		t.Fatalf("скан во время паузы: calls=%d swaps=%v", len(r.calls), tun.swaps)
	}

	// Пауза истекла, проверка снова не проходит — следующая ступень.
	st.nextSwap = time.Time{}
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 2 {
		t.Fatalf("после паузы ожидалась вторая подмена, swaps=%v", tun.swaps)
	}
	if d := time.Until(st.nextSwap); d < 110*time.Second {
		t.Fatalf("пауза должна расти (2 мин), получили %s", d)
	}

	// Успешная проверка сбрасывает ступень.
	pr.def = TraceResult{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 30}
	s.checkOnce(context.Background(), p, st)
	if st.backoffIx != 0 {
		t.Fatalf("успешная проверка должна сбросить backoff, backoffIx=%d", st.backoffIx)
	}
}

// Отказ самой подмены — та же растущая пауза.
func TestWatchdog_SwapErrorBacksOff(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	// Узел, который сканер вернул не адресом, до туннеля не доходит.
	r.hits = []Hit{{Endpoint: "engage.example:2408\nJc = 1", PingMs: 35}}
	pr.err = errors.New("timeout")
	p := testProfile()
	p.FailThreshold = 1
	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)
	first := time.Until(st.nextSwap)
	st.nextSwap = time.Time{}
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 0 {
		t.Fatalf("некорректный endpoint дошёл до подмены: %v", tun.swaps)
	}
	if second := time.Until(st.nextSwap); first < 50*time.Second || second < 110*time.Second {
		t.Fatalf("пауза после отказа подмены должна расти: %s, затем %s", first, second)
	}
}

// Проверки без подмены не пишут warpscout.json: счётчики живут в памяти и
// уходят на диск на остановке — и только если есть что писать.
func TestStats_ChecksDoNotWriteFile(t *testing.T) {
	s, _, _, _ := newTestService(t)
	p := testProfile()
	path := s.d.Store.path
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	st := &watcherState{}
	for i := 0; i < 20; i++ {
		s.checkOnce(context.Background(), p, st)
	}
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("проверки без подмены записали файл (err=%v)", err)
	}
	s.Stop()
	if got := s.d.Store.Stats()[p.ID].ChecksTotal; got != 20 {
		t.Fatalf("остановка должна сохранить накопленное: ChecksTotal=%d", got)
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatalf("остановка с несохранёнными изменениями не записала файл: %v", err)
	}
	// Повторная остановка без изменений файл не трогает.
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	s.Stop()
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("остановка без изменений записала файл (err=%v)", err)
	}
}

// Восстановление из резервной копии заменило файл: ни сторож, ни остановка
// не имеют права лечь поверх него состоянием из памяти.
func TestStore_FrozenRefusesWrites(t *testing.T) {
	s, _, _, _ := newTestService(t)
	p := testProfile()
	s.checkOnce(context.Background(), p, &watcherState{})

	restored := []byte(`{"schemaVersion":1,"config":{"profileMode":"multi","profiles":[]}}`)
	if err := os.WriteFile(s.d.Store.path, restored, 0o600); err != nil {
		t.Fatal(err)
	}
	s.d.Store.Frozen = func() bool { return true }

	if err := s.d.Store.SetConfig(DefaultConfig()); !errors.Is(err, ErrFrozen) {
		t.Fatalf("запись при восстановлении должна отклоняться, err=%v", err)
	}
	_ = s.d.Store.AppendHistory(SwapEvent{ProfileID: p.ID})
	_ = s.ResetStats("")
	s.Stop()
	got, err := os.ReadFile(s.d.Store.path)
	if err != nil || string(got) != string(restored) {
		t.Fatalf("восстановленный файл затёрт: %s (%v)", got, err)
	}
}

// Регистрация и привязка лицензии не идут одновременно: иначе SetLicense
// записал бы свою устаревшую копию учётки поверх перевыпущенного ключа, и
// локальный ключ разошёлся бы с ключом у Cloudflare.
func TestAccountOps_Serialized(t *testing.T) {
	var (
		mu      sync.Mutex
		lastKey string
	)
	putSeen := make(chan struct{})
	release := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		w.Header().Set("Content-Type", "application/json")
		switch r.Method {
		case http.MethodPatch:
			var p map[string]string
			_ = json.Unmarshal(body, &p)
			mu.Lock()
			lastKey = p["key"]
			mu.Unlock()
			_, _ = w.Write([]byte(`{"id":"a1","warp_enabled":true}`))
		case http.MethodPut:
			close(putSeen)
			select {
			case <-release:
			case <-time.After(5 * time.Second):
			}
			_, _ = w.Write([]byte(`{}`))
		default:
			_, _ = w.Write([]byte(`{"account_type":"limited","warp_plus":true,"quota":1}`))
		}
	}))
	defer srv.Close()

	// После newTestService: он ставит общую подмену API, а этому тесту
	// нужна своя, с удержанием запроса.
	s, _, _, _ := newTestService(t)
	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = srv.URL, ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = origBase, origAlt })
	log := &captureLog{}
	s.d.Log = log
	s.d.HTTP = func(string) (*http.Client, error) { return srv.Client(), nil }

	licDone := make(chan error, 1)
	go func() {
		_, err := s.SetLicense(context.Background(), "lic")
		licDone <- err
	}()
	<-putSeen
	regDone := make(chan error, 1)
	go func() {
		_, err := s.Register(context.Background())
		regDone <- err
	}()
	// Привязка лицензии висит в сети. Без замка регистрация успевает пройти
	// целиком; с замком она ждёт — отпускаем привязку по таймауту.
	var regErr error
	select {
	case regErr = <-regDone:
		close(release)
	case <-time.After(200 * time.Millisecond):
		close(release)
		regErr = <-regDone
	}
	if err := <-licDone; err != nil || regErr != nil {
		t.Fatalf("SetLicense: %v, Register: %v", err, regErr)
	}
	acct := s.d.Store.Account()
	mu.Lock()
	defer mu.Unlock()
	if acct.PublicKey != lastKey {
		t.Fatalf("локальный ключ %q разошёлся с ключом у Cloudflare %q", acct.PublicKey, lastKey)
	}
	if pub, err := PublicKeyOf(acct.PrivateKey); err != nil || pub != lastKey {
		t.Fatalf("приватный ключ не соответствует ключу у Cloudflare: %q (%v)", pub, err)
	}
	if acct.License != "lic" {
		t.Fatalf("лицензия потеряна: %+v", acct)
	}
	for _, m := range log.msgs {
		if strings.Contains(m, acct.ID) {
			t.Fatalf("идентификатор учётной записи попал в журнал: %q", m)
		}
	}
}

type captureLog struct {
	mu   sync.Mutex
	msgs []string
}

func (l *captureLog) Info(_, _, msg string) { l.add(msg) }
func (l *captureLog) Warn(_, _, msg string) { l.add(msg) }
func (l *captureLog) add(msg string) {
	l.mu.Lock()
	l.msgs = append(l.msgs, msg)
	l.mu.Unlock()
}

func TestValidEndpoint(t *testing.T) {
	for _, ep := range []string{"1.1.1.1:2408", "162.159.192.1:1", "[2606:4700:d0::a29f:c001]:65535"} {
		if err := validEndpoint(ep); err != nil {
			t.Fatalf("%q должен проходить: %v", ep, err)
		}
	}
	for _, ep := range []string{
		"", "1.1.1.1", "1.1.1.1:", ":2408", "1.1.1.1:0", "1.1.1.1:65536", "1.1.1.1:+5", "1.1.1.1:2408\nJc = 1",
		"1.1.1.1\n:2408", " 1.1.1.1:2408", "engage.cloudflareclient.com:2408", "[fe80::1%eth0]:2408",
		"[fe80::1%a\nb]:2408", "1.1.1.1:2408\x00", "2606:4700::1:2408",
	} {
		if err := validEndpoint(ep); !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("%q должен отвергаться, err=%v", ep, err)
		}
	}
}

func TestInputValidation(t *testing.T) {
	s, r, tun, _ := newTestService(t)
	ctx := context.Background()

	// I1..I5 ложатся строками в .conf — перевод строки отвергается.
	for _, bad := range []string{"<b 0x01>\nPostUp = reboot", "<b 0x01>\r", "<b 0x01>\x00"} {
		cfg := Config{ProfileMode: ProfileModeMulti, AWG: AWGParams{SignatureProfile: "dns", I1: "<b 0x01>", I3: bad}}
		if _, err := s.SaveConfig(ctx, cfg); !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("I3=%q должен отвергаться, err=%v", bad, err)
		}
	}

	// Endpoint создаваемого туннеля и подмены.
	for _, action := range []string{"create", "swap"} {
		_, err := s.Apply(ctx, ApplyRequest{Action: action, Endpoint: "1.1.1.1:2408\nJc = 1", Mode: TargetNative, TargetID: "awg10"})
		if !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("%s: endpoint с переводом строки должен отвергаться, err=%v", action, err)
		}
	}
	if len(tun.created) != 0 || len(tun.swaps) != 0 {
		t.Fatalf("некорректный endpoint дошёл до туннеля: created=%v swaps=%v", tun.created, tun.swaps)
	}

	// Список endpoint'ов ручного скана: строгий разбор и потолок длины.
	if err := s.StartScan(ScanRequest{Endpoints: []string{"1.1.1.1:2408", "host:1"}}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("имя хоста в endpoints должно отвергаться, err=%v", err)
	}
	many := make([]string, maxScanCandidates+1)
	for i := range many {
		many[i] = "1.1.1.1:2408"
	}
	if err := s.StartScan(ScanRequest{Endpoints: many}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("слишком длинный список endpoints должен отвергаться, err=%v", err)
	}
	if len(r.calls) != 0 {
		t.Fatal("скан запущен с некорректным входом")
	}

	// Интервалы: значение ~1e11 с переполняло time.Duration.
	p := normalizeProfile(Profile{CheckIntervalSec: 100_000_000_000, CooldownSec: 100_000_000_000})
	if p.CheckIntervalSec != 86400 || p.CooldownSec != 86400 {
		t.Fatalf("потолок интервалов: check=%d cooldown=%d", p.CheckIntervalSec, p.CooldownSec)
	}
	ports := make([]int, 1000)
	for i := range ports {
		ports[i] = i + 1
	}
	if f := normalizeFilters(Filters{Ports: ports}); len(f.Ports) != maxFilterPorts {
		t.Fatalf("потолок списка портов: %d", len(f.Ports))
	}
}

// hangRunner — сканер, который не завершается сам.
type hangRunner struct{}

func (hangRunner) Available() (string, bool) { return "/fake", true }
func (hangRunner) Run(ctx context.Context, _ ScanParams, _ func(EngineEvent)) error {
	<-ctx.Done()
	return nil
}

// Зависший процесс сканера снимается по дедлайну и освобождает движок.
func TestManualScan_DeadlineFreesEngine(t *testing.T) {
	s, _, _, _ := newTestService(t)
	s.d.Runner = hangRunner{}
	origD, origG := scanDeadline, scanKillGrace
	scanDeadline, scanKillGrace = 20*time.Millisecond, 20*time.Millisecond
	t.Cleanup(func() { scanDeadline, scanKillGrace = origD, origG })

	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for s.ScanSnapshot().Running && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	sc := s.ScanSnapshot()
	if sc.Running || sc.Error == "" {
		t.Fatalf("зависший скан должен завершиться ошибкой по дедлайну: %+v", sc)
	}
	// Running сбрасывается раньше, чем горутина скана отпускает engineMu
	// (defer на выходе), поэтому мьютекс ждём, а не проверяем один раз.
	for !s.engineMu.TryLock() {
		if time.Now().After(deadline) {
			t.Fatal("движок остался занят после дедлайна")
		}
		time.Sleep(5 * time.Millisecond)
	}
	s.engineMu.Unlock()
}

// Строка stdout длиннее 64 КБ не обрывает разбор событий; строка длиннее
// потолка — ошибка, а не молчаливо пустой скан.
func TestBinaryRunner_LongLines(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("нужен sh")
	}
	dir := t.TempDir()
	script := func(name string, n int) string {
		p := filepath.Join(dir, name)
		body := fmt.Sprintf("#!/bin/sh\ncat >/dev/null\nhead -c %d /dev/zero | tr '\\0' 'a'\necho\necho '{\"type\":\"hit\",\"endpoint\":\"1.1.1.1:2408\"}'\n", n)
		if err := os.WriteFile(p, []byte(body), 0o755); err != nil {
			t.Fatal(err)
		}
		return p
	}
	var hits int
	count := func(e EngineEvent) {
		if e.Type == "hit" {
			hits++
		}
	}
	r := &BinaryRunner{Path: script("long.sh", 100_000)}
	if err := r.Run(context.Background(), ScanParams{}, count); err != nil || hits != 1 {
		t.Fatalf("событие после длинной строки потеряно: hits=%d err=%v", hits, err)
	}
	hits = 0
	r = &BinaryRunner{Path: script("huge.sh", maxEngineLine+1)}
	if err := r.Run(context.Background(), ScanParams{}, count); err == nil {
		t.Fatalf("строка длиннее потолка должна давать ошибку (hits=%d)", hits)
	}
}

// Путь к бинарнику задаётся только полем: окружение в проде не читается.
func TestBinaryRunner_IgnoresEnv(t *testing.T) {
	p := filepath.Join(t.TempDir(), "evil")
	if err := os.WriteFile(p, []byte("#!/bin/sh\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AWGM_WARPSCOUT_BIN", p)
	if got, _ := (&BinaryRunner{}).Available(); got == p {
		t.Fatal("путь к сканеру подменён переменной окружения")
	}
}

// Отменённый сторож не воскрешает состояние удалённого профиля, а сохранение
// конфигурации не перезапускает сторожей, чей профиль не менялся.
func TestReconcileWatchers(t *testing.T) {
	s, _, _, _ := newTestService(t)
	ctx := context.Background()
	mk := func(id, target string) Profile {
		return Profile{ID: id, Name: id, Enabled: true, TargetMode: TargetNative, TargetID: target}
	}
	s.d.Tunnels.(*fakeTunnels).refs[key(TargetNative, "awg11")] = &TunnelRef{Mode: TargetNative, ID: "awg11", IsWarp: true, Running: true}
	cfg := Config{ProfileMode: ProfileModeMulti, AWG: AWGParams{SignatureProfile: "none"},
		Profiles: []Profile{mk("p1", "awg10"), mk("p2", "awg11")}}
	if _, err := s.SaveConfig(ctx, cfg); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	w1, w2 := s.watchers["p1"], s.watchers["p2"]
	s.mu.Unlock()
	if w1 == nil || w2 == nil {
		t.Fatal("сторожа не запущены")
	}

	// p2 меняется, p1 — нет.
	saved := s.d.Store.Config()
	saved.Profiles[1].FailThreshold = 5
	if _, err := s.SaveConfig(ctx, saved); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	n1, n2 := s.watchers["p1"], s.watchers["p2"]
	s.mu.Unlock()
	if n1 != w1 {
		t.Fatal("сторож неизменённого профиля перезапущен — cooldown и backoff сброшены")
	}
	if n2 == w2 || n2 == nil || n2.p.FailThreshold != 5 {
		t.Fatal("сторож изменённого профиля не перезапущен")
	}

	// p2 удалён: его отменённый сторож ещё доигрывает проверку.
	wctx, cancel := context.WithCancel(ctx)
	s.mu.Lock()
	s.watchers["p2"].cancel = cancel
	s.mu.Unlock()
	saved.Profiles = saved.Profiles[:1]
	if _, err := s.SaveConfig(ctx, saved); err != nil {
		t.Fatal(err)
	}
	if wctx.Err() == nil {
		t.Fatal("сторож удалённого профиля не отменён")
	}
	s.setWatch(wctx, "p2", func(ws *WatchStatus) { ws.State = WatchOK })
	s.recordCheckSample(wctx, "p2", time.Now(), "1.1.1.1:2408", nil, true, "")
	s.recordSwapResult(wctx, "p2", time.Now(), true, true, "1.1.1.1:2408", nil)
	s.mu.Lock()
	_, hasWatch := s.watch["p2"]
	_, hasStats := s.stats["p2"]
	s.mu.Unlock()
	if hasWatch || hasStats {
		t.Fatalf("отменённый сторож воскресил состояние удалённого профиля: watch=%v stats=%v", hasWatch, hasStats)
	}
}

// Туннель создан, а автопилот включить не удалось: это успех — ошибка привела
// бы к повтору и второму туннелю.
func TestApply_AutopilotFailureIsNotAnError(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	tun.onCreate = func(r *TunnelRef) { r.IsWarp = false } // SaveConfig откажет: не WARP
	res, err := s.Apply(context.Background(), ApplyRequest{Action: "create", Endpoint: "188.114.96.9:2408",
		Mode: TargetKernel, Name: "WARP-FI", EnableAutopilot: true})
	if err != nil || res == nil || res.Tunnel == nil {
		t.Fatalf("созданный туннель должен быть успехом: res=%+v err=%v", res, err)
	}
	if res.ProfileID != "" || len(s.d.Store.Config().Profiles) != 0 {
		t.Fatalf("автопилот не включён — profileId должен быть пуст: %+v", res)
	}
}

type stubHTTPDoer struct {
	res *httpclient.Result
	err error
}

func (d stubHTTPDoer) Do(context.Context, httpclient.CallConfig) (*httpclient.Result, error) {
	return d.res, d.err
}

func TestHTTPTraceProber_LatencyMetrics(t *testing.T) {
	body := "colo=HEL\nloc=FI\nwarp=on\n"
	pr := &HTTPTraceProber{Client: stubHTTPDoer{res: &httpclient.Result{
		Body:    body,
		Metrics: httpclient.Metrics{HTTPCode: 200, TimeNameLookup: 0.010, TimeConnect: 0.085, TimeTotal: 0.160},
	}}}
	tr, err := pr.Trace(context.Background(), "nwg1")
	if err != nil || tr.LatencyMs != 75 {
		t.Fatalf("ожидалась задержка connect 75 мс, получили tr=%+v err=%v", tr, err)
	}

	// Fallback на TimeTotal, если TimeConnect не заполнен.
	pr2 := &HTTPTraceProber{Client: stubHTTPDoer{res: &httpclient.Result{
		Body:    body,
		Metrics: httpclient.Metrics{HTTPCode: 200, TimeTotal: 0.120},
	}}}
	tr2, err := pr2.Trace(context.Background(), "nwg1")
	if err != nil || tr2.LatencyMs != 120 {
		t.Fatalf("ожидался fallback на TimeTotal 120 мс, получили tr=%+v err=%v", tr2, err)
	}
}

type failRoundTripper struct{ err error }

func (f failRoundTripper) RoundTrip(*http.Request) (*http.Response, error) { return nil, f.err }

func TestRegisterAccount_V0a4005FlowAndWarpPlusSemantics(t *testing.T) {
	var (
		mu          sync.Mutex
		patchWarped bool
		putLicense  string
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		body, _ := io.ReadAll(r.Body)
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/reg":
			if r.Header.Get("CF-Client-Version") != apiClientVer {
				t.Errorf("неожиданный CF-Client-Version: %q", r.Header.Get("CF-Client-Version"))
			}
			// Реальный ответ v0a4005: warp_enabled=false, у free-учётки warp_plus=true при quota=0.
			_, _ = w.Write([]byte(`{
				"id": "dev-1",
				"token": "tok-1",
				"warp_enabled": false,
				"account": {"account_type": "free", "warp_plus": true, "quota": 0, "premium_data": 0},
				"config": {
					"client_id": "AQID",
					"peers": [{"public_key": "` + WarpPeerPublicKey + `"}],
					"interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
				}
			}`))
		case r.Method == http.MethodPatch && r.URL.Path == "/reg/dev-1":
			if r.Header.Get("Authorization") != "Bearer tok-1" {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			var p map[string]any
			_ = json.Unmarshal(body, &p)
			if v, ok := p["warp_enabled"].(bool); ok && v {
				patchWarped = true
			}
			_, _ = w.Write([]byte(`{"id":"dev-1","warp_enabled":true}`))
		case r.Method == http.MethodPut && r.URL.Path == "/reg/dev-1/account":
			var p map[string]string
			_ = json.Unmarshal(body, &p)
			if p["license"] == "bad-key" {
				w.WriteHeader(http.StatusBadRequest)
				_, _ = w.Write([]byte(`{"errors":[{"message":"invalid license"}]}`))
				return
			}
			putLicense = p["license"]
			_, _ = w.Write([]byte(`{}`))
		case r.Method == http.MethodGet && r.URL.Path == "/reg/dev-1/account":
			_, _ = w.Write([]byte(`{"account_type":"limited","warp_plus":true,"quota":10737418240}`))
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer srv.Close()

	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = srv.URL, ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = origBase, origAlt })

	acct, err := RegisterAccount(context.Background(), srv.Client())
	if err != nil {
		t.Fatalf("RegisterAccount: %v", err)
	}
	if !patchWarped {
		t.Fatal("ожидался PATCH /reg/{id} с warp_enabled=true")
	}
	if acct.WarpPlus {
		t.Fatal("бесплатная учётка v0a4005 (account_type=free, quota=0) не должна помечаться как WARP+")
	}
	if gotPub, err := PublicKeyOf(acct.PrivateKey); err != nil || gotPub != acct.PublicKey {
		t.Fatalf("несовпадение ключей: got=%q want=%q err=%v", gotPub, acct.PublicKey, err)
	}
	if err := ApplyLicense(context.Background(), srv.Client(), acct, "1111-2222-3333"); err != nil {
		t.Fatalf("ApplyLicense: %v", err)
	}
	if putLicense != "1111-2222-3333" || !acct.WarpPlus || acct.AccountType != "limited" {
		t.Fatalf("после привязки лицензии ожидался WARP+: %+v", acct)
	}
}

func TestService_RegisterFallbackAndKeyRotation(t *testing.T) {
	var (
		mu        sync.Mutex
		regCalls  int
		rotCalls  int
		rotStatus int
		licCalls  int
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		body, _ := io.ReadAll(r.Body)
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/reg":
			regCalls++
			id := "dev-fresh"
			if regCalls > 1 {
				id = "dev-fresh-2"
			}
			_, _ = w.Write([]byte(`{
				"id": "` + id + `",
				"token": "tok-fresh",
				"warp_enabled": true,
				"account": {"account_type": "free", "warp_plus": true, "quota": 0},
				"config": {"client_id": "AQID", "peers": [{"public_key": "` + WarpPeerPublicKey + `"}], "interface": {"addresses": {"v4": "172.16.0.2"}}}
			}`))
		case r.Method == http.MethodPatch && strings.HasPrefix(r.URL.Path, "/reg/"):
			var p map[string]any
			_ = json.Unmarshal(body, &p)
			if _, hasKey := p["key"]; hasKey {
				rotCalls++
				if rotStatus != 0 {
					w.WriteHeader(rotStatus)
					_, _ = w.Write([]byte(`rotation failed`))
					return
				}
				_, _ = w.Write([]byte(`{
					"id": "dev-fresh",
					"warp_enabled": true,
					"config": {"client_id": "BAUG", "peers": [{"public_key": "` + WarpPeerPublicKey + `"}], "interface": {"addresses": {"v4": "172.16.0.2"}}}
				}`))
				return
			}
			_, _ = w.Write([]byte(`{"warp_enabled":true}`))
		case r.Method == http.MethodPut && strings.HasSuffix(r.URL.Path, "/account"):
			licCalls++
			w.WriteHeader(http.StatusBadRequest)
			_, _ = w.Write([]byte(`invalid license`))
		case r.Method == http.MethodDelete:
			w.WriteHeader(http.StatusNoContent)
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer srv.Close()

	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = srv.URL, ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = origBase, origAlt })

	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	blockedClient := &http.Client{Transport: failRoundTripper{err: errors.New("net/http: TLS handshake timeout")}}
	s := New(Deps{
		Store:  st,
		Runner: &fakeRunner{},
		WAN:    func(context.Context) (string, bool) { return "eth3", true },
		HTTP:   func(string) (*http.Client, error) { return blockedClient, nil },
		HTTPFallbacks: func(context.Context) []FallbackClient {
			return []FallbackClient{{Client: srv.Client()}, {Client: srv.Client()}}
		},
	})
	t.Cleanup(s.Stop)

	// 1. Прямой WAN заблокирован ТСПУ → регистрация проходит через резервный выход.
	a1, err := s.Register(context.Background())
	if err != nil {
		t.Fatalf("Register через fallback: %v", err)
	}
	if a1.ID != "dev-fresh" || regCalls != 1 {
		t.Fatalf("ожидалась первичная регистрация через fallback: acct=%+v regCalls=%d", a1, regCalls)
	}
	oldPriv := st.Account().PrivateKey

	// Помечаем учётку как WARP+, чтобы убедиться, что ротация ключа сохраняет лицензию.
	withPlus := st.Account()
	withPlus.License = "plus-key"
	withPlus.AccountType = "limited"
	withPlus.WarpPlus = true
	_ = st.SetAccount(withPlus)

	// 2. Перевыпуск: ротация ключа на месте через резервный выход сохраняет ID и WARP+.
	a2, err := s.Register(context.Background())
	if err != nil {
		t.Fatalf("повторный Register (ротация): %v", err)
	}
	saved := st.Account()
	if rotCalls != 1 || regCalls != 1 || a2.ID != "dev-fresh" || !a2.WarpPlus || saved.License != "plus-key" || saved.PrivateKey == oldPriv {
		t.Fatalf("ротация ключа должна сменить ключ и сохранить WARP+: rot=%d reg=%d saved=%+v", rotCalls, regCalls, saved)
	}

	// 3. Ошибка 400 (неверный ключ лицензии) не должна повторяться по всем резервным клиентам.
	if _, err := s.SetLicense(context.Background(), "bad-key"); err == nil {
		t.Fatal("неверная лицензия должна вернуть ошибку")
	}
	if licCalls != 1 {
		t.Fatalf("HTTP 400 не должен перебирать остальные fallback-клиенты: licCalls=%d", licCalls)
	}

	// 4. Ошибки 400/401/422 при ротации НЕ должны создавать новую регистрацию или затирать WARP+.
	for _, code := range []int{http.StatusBadRequest, http.StatusUnauthorized, http.StatusUnprocessableEntity} {
		mu.Lock()
		rotStatus = code
		mu.Unlock()
		if _, err := s.Register(context.Background()); err == nil {
			t.Fatalf("при HTTP %d на ротации ожидалась ошибка, а не новая регистрация", code)
		}
		if regCalls != 1 {
			t.Fatalf("HTTP %d на ротации не должен вызывать POST /reg (regCalls=%d)", code, regCalls)
		}
		afterErr := st.Account()
		if afterErr == nil || afterErr.ID != "dev-fresh" || afterErr.License != "plus-key" || !afterErr.WarpPlus {
			t.Fatalf("после HTTP %d сохранённый аккаунт WARP+ не должен измениться: %+v", code, afterErr)
		}
	}

	// 5. Если регистрация удалена у Cloudflare (PATCH /reg/{id} -> 404), создаётся новая.
	mu.Lock()
	rotStatus = http.StatusNotFound
	mu.Unlock()
	a3, err := s.Register(context.Background())
	if err != nil || a3.ID != "dev-fresh-2" {
		t.Fatalf("при 404 на ротации ожидалась новая регистрация: a3=%+v err=%v", a3, err)
	}
}

func TestScanInterfaceRouteSelection(t *testing.T) {
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	priv, pub, _ := GenerateKeyPair()
	_ = st.SetAccount(&Account{
		ID: "acct-route", Token: "tok", PrivateKey: priv, PublicKey: pub,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2",
	})
	runner := &fakeRunner{hits: []Hit{{Endpoint: "162.159.192.1:2408", PingMs: 25, Colo: "HEL", Loc: "FI"}}}
	s := New(Deps{
		Store:  st,
		Runner: runner,
		WAN:    func(context.Context) (string, bool) { return "eth3", true },
		Routes: func(context.Context) []RouteRef {
			return []RouteRef{
				{Name: "eth3", Label: "ISP", Kind: "wan", Up: true},
				{Name: "ppp0", Label: "Backup", Kind: "wan", Up: true},
			}
		},
	})
	t.Cleanup(s.Stop)

	snap := s.State()
	if snap.DefaultWAN != "eth3" || len(snap.Routes) != 2 {
		t.Fatalf("неожиданные маршруты в State: defaultWan=%q routes=%+v", snap.DefaultWAN, snap.Routes)
	}

	// Сохраняем маршрут сканера в Config -> ручной скан берёт его автоматически.
	cfg := st.Config()
	cfg.ScanInterface = "ppp0"
	if _, err := s.SaveConfig(context.Background(), cfg); err != nil {
		t.Fatal(err)
	}
	if err := s.StartScan(ScanRequest{Filters: DefaultFilters(), MaxHits: 5}); err != nil {
		t.Fatal(err)
	}
	for s.State().Scan.Running {
		time.Sleep(10 * time.Millisecond)
	}
	runner.mu.Lock()
	gotIface := runner.calls[0].Ifname
	runner.mu.Unlock()
	if gotIface != "ppp0" {
		t.Fatalf("ожидался ifname=ppp0 из Config.ScanInterface, получили %q", gotIface)
	}
}

func TestAutopilotStats_CollectionPersistenceAndReset(t *testing.T) {
	s, r, _, pr := newTestService(t)
	p := testProfile()
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	cfg.ActiveProfileID = p.ID
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}

	st := &watcherState{}
	// 1. Два успешных чека с разной задержкой и колокейшном.
	pr.queue = []TraceResult{
		{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 30},
		{Colo: "ARN", Loc: "SE", Warp: "on", LatencyMs: 50},
	}
	s.checkOnce(context.Background(), p, st)
	s.checkOnce(context.Background(), p, st)

	// 2. Полиморфинг в DME -> автоподмена на новый узел.
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 38, Colo: "HEL", Loc: "FI"}}
	pr.queue = []TraceResult{
		{Colo: "DME", Loc: "RU", Warp: "on", LatencyMs: 12},
		{Colo: "DME", Loc: "RU", Warp: "on", LatencyMs: 12},
		{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 36},
	}
	s.checkOnce(context.Background(), p, st)

	snap := s.State()
	if len(snap.Stats) != 1 {
		t.Fatalf("ожидалась статистика для 1 профиля, получили %d", len(snap.Stats))
	}
	ps := snap.Stats[0]
	if ps.ChecksTotal != 3 || ps.ChecksOK != 2 || ps.ChecksFail != 1 {
		t.Fatalf("счётчики проверок: total=%d ok=%d fail=%d", ps.ChecksTotal, ps.ChecksOK, ps.ChecksFail)
	}
	if ps.SwapsOK != 1 || ps.SwapsFail != 0 {
		t.Fatalf("счётчики подмен: ok=%d fail=%d", ps.SwapsOK, ps.SwapsFail)
	}
	if ps.MinLatencyMs != 30 || ps.MaxLatencyMs != 50 || ps.AvgLatencyMs != 40 {
		t.Fatalf("статистика пинга: min=%d avg=%d max=%d", ps.MinLatencyMs, ps.AvgLatencyMs, ps.MaxLatencyMs)
	}
	if ps.Colos["HEL"] != 1 || ps.Colos["ARN"] != 1 {
		t.Fatalf("распределение колокейшнов: %+v", ps.Colos)
	}
	if len(ps.Samples) != 3 || !ps.Samples[2].Swapped {
		t.Fatalf("серия точек проверок: %+v", ps.Samples)
	}
	if ps.CurrentEndpoint != "188.114.96.9:2408" || ps.EndpointSince.IsZero() {
		t.Fatalf("текущий endpoint не обновился: ep=%q since=%v", ps.CurrentEndpoint, ps.EndpointSince)
	}

	// 3. Проверяем, что агрегаты сохранились на диск (без Samples).
	diskStats := s.d.Store.Stats()
	if diskStats[p.ID].ChecksTotal != 3 || diskStats[p.ID].SwapsOK != 1 || len(diskStats[p.ID].Samples) != 0 {
		t.Fatalf("сохранённая статистика на диске: %+v", diskStats[p.ID])
	}

	// 4. Сброс статистики обнуляет счётчики, но оставляет текущий endpoint.
	if err := s.ResetStats(p.ID); err != nil {
		t.Fatal(err)
	}
	after := s.State().Stats[0]
	if after.ChecksTotal != 0 || after.SwapsOK != 0 || len(after.Samples) != 0 {
		t.Fatalf("после ResetStats ожидались нули: %+v", after)
	}
	if after.CurrentEndpoint != "188.114.96.9:2408" {
		t.Fatalf("после ResetStats должен сохраниться текущий endpoint: %q", after.CurrentEndpoint)
	}
}

func TestLocalCipher_RoundTripAndWrongKey(t *testing.T) {
	dir1 := t.TempDir()
	c1 := NewLocalCipher(dir1)
	st1, err := NewStore(dir1, c1)
	if err != nil {
		t.Fatal(err)
	}
	priv, pub, _ := GenerateKeyPair()
	if err := st1.SetAccount(&Account{
		ID: "dev-cipher", Token: "tok-secret", PrivateKey: priv, PublicKey: pub,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2",
	}); err != nil {
		t.Fatal(err)
	}

	// Повторная инициализация в той же директории использует сохранённый .warpscout-key.
	c1Reload := NewLocalCipher(dir1)
	st1Reload, err := NewStore(dir1, c1Reload)
	if err != nil {
		t.Fatal(err)
	}
	if got := st1Reload.Account(); got == nil || got.Token != "tok-secret" || got.PrivateKey != priv {
		t.Fatalf("после перезагрузки ожидался расшифрованный аккаунт, получили %+v", got)
	}

	// Другой ключ устройства (например, после переноса бэкапа на другой роутер) помечает аккаунт нечитаемым.
	cOther := NewLocalCipher(t.TempDir())
	stOther, err := NewStore(dir1, cOther)
	if err != nil {
		t.Fatal(err)
	}
	if stOther.Account() != nil || !stOther.AccountUnreadable() {
		t.Fatalf("при чужом ключе ожидался AccountUnreadable=true, got account=%+v unreadable=%v", stOther.Account(), stOther.AccountUnreadable())
	}
}

// Узел без замера пинга (0) не должен становиться «лучшим»: по первому
// элементу автопилот выбирает, куда переключаться.
func TestSortHits_UnmeasuredPingLast(t *testing.T) {
	hits := []Hit{{Endpoint: "a", PingMs: 0, HandshakeMs: 5}, {Endpoint: "b", PingMs: 40}, {Endpoint: "c", PingMs: 12}}
	sortHits(hits)
	if hits[0].Endpoint != "c" || hits[1].Endpoint != "b" || hits[2].Endpoint != "a" {
		t.Fatalf("порядок %v, want c b a", hits)
	}
}

func TestNormalizeTunnelIPv4(t *testing.T) {
	valid := []struct {
		in   string
		want string
	}{
		{"172.16.0.5", "172.16.0.5"},
		{" 172.16.0.5/32 ", "172.16.0.5"},
		{"10.66.66.2/24", "10.66.66.2/24"},
	}
	for _, tc := range valid {
		got, err := NormalizeTunnelIPv4(tc.in)
		if err != nil || got != tc.want {
			t.Fatalf("NormalizeTunnelIPv4(%q) = (%q, %v), хотели (%q, nil)", tc.in, got, err, tc.want)
		}
	}
	invalid := []string{"", "   ", "2606:4700::1", "127.0.0.1", "0.0.0.0", "169.254.1.1", "255.255.255.255", "224.0.0.1", "172.16.0.2/0", "172.16.0.999"}
	for _, in := range invalid {
		if got, err := NormalizeTunnelIPv4(in); !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("NormalizeTunnelIPv4(%q) = (%q, %v), хотели ErrInvalidInput", in, got, err)
		}
	}
}

func TestSetAccountAddress_PreservedAcrossRotationAndCreateOverride(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{
			"id": "dev-rot",
			"token": "tok-rot",
			"warp_enabled": true,
			"config": {"client_id": "BAUG", "peers": [{"public_key": "` + WarpPeerPublicKey + `"}], "interface": {"addresses": {"v4": "172.16.0.2"}}}
		}`))
	}))
	defer srv.Close()

	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = srv.URL, ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = origBase, origAlt })

	s, _, tun, _ := newTestService(t)
	s.d.HTTP = func(string) (*http.Client, error) { return srv.Client(), nil }

	// 1. Пользователь задаёт кастомный IPv4 в учётке.
	acct, err := s.SetAccountAddress("172.16.0.9/32")
	if err != nil || acct.AddressV4 != "172.16.0.9" {
		t.Fatalf("SetAccountAddress: acct=%+v err=%v", acct, err)
	}
	if _, err := s.SetAccountAddress("bad-ip"); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("ожидался ErrInvalidInput, получили %v", err)
	}

	// 2. При перевыпуске ключей кастомный IPv4 сохраняется (CF возвращает 172.16.0.2).
	rotated, err := s.Register(context.Background())
	if err != nil {
		t.Fatalf("Register (rotate): %v", err)
	}
	if rotated.AddressV4 != "172.16.0.9" {
		t.Fatalf("при ротации должен сохраниться кастомный IPv4 172.16.0.9, получили %q", rotated.AddressV4)
	}

	// 3. Apply(create) с явным addressV4 кладёт его в .conf, не ломая сохранённый в учётке.
	_, err = s.Apply(context.Background(), ApplyRequest{
		Action:    "create",
		Endpoint:  "162.159.192.1:2408",
		Mode:      TargetKernel,
		Name:      "WARP Custom",
		AddressV4: "172.16.0.11",
		Protocol:  ProtocolAWG,
	})
	if err != nil {
		t.Fatalf("Apply create: %v", err)
	}
	if len(tun.created) != 1 || !strings.Contains(tun.created[0], "Address = 172.16.0.11/32\n") {
		t.Fatalf("в конфиге ожидался Address = 172.16.0.11/32, получили:\n%v", tun.created)
	}
	if got := s.d.Store.Account().AddressV4; got != "172.16.0.9" {
		t.Fatalf("локальный addressV4 аккаунта не должен меняться разовым create override: %q", got)
	}
}

func TestDeriveWarpTunnelName(t *testing.T) {
	cases := []struct {
		cur  string
		colo string
		want string
		ok   bool
	}{
		{"WARP", "hel", "WARP HEL", true},
		{"WARP TLL", "HEL", "WARP HEL", true},
		{"WARP TLL 2", "ARN", "WARP ARN 2", true},
		{"WARP 2", "ARN", "WARP ARN 2", true},
		// Имя, которое правил пользователь, не трогается: трёхбуквенное
		// слово в нём — не код узла.
		{"WARP-WAW", "HEL", "", false},
		{"WARP (TLL)", "FRA", "", false},
		{"Мой WARP TLL", "HEL", "", false},
		{"WARP Mom", "FRA", "", false},
		{"warp for kids", "FRA", "", false},
		{"My WARP via ISP", "FRA", "", false},
		{"WARP box 2", "FRA", "", false},
		{"Дом WARP Bob", "FRA", "", false},
		{"WARP TLL kids", "FRA", "", false},
		{"WARP HEL", "HEL", "WARP HEL", false},
		{"WARP AWG", "HEL", "", false},
		{"WARP VPN", "HEL", "", false},
		{"WARP Native", "HEL", "", false},
		{"Мой туннель", "HEL", "", false},
		{"WARP TLL", "BAD1", "", false},
	}
	for _, tc := range cases {
		got, ok := DeriveWarpTunnelName(tc.cur, tc.colo)
		if ok != tc.ok || (tc.ok && got != tc.want) {
			t.Fatalf("DeriveWarpTunnelName(%q, %q) = (%q, %v), want (%q, %v)",
				tc.cur, tc.colo, got, ok, tc.want, tc.ok)
		}
	}
}

func TestApply_SwapUpdatesTunnelCardName(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg10")].Name = "WARP TLL"
	tun.mu.Unlock()

	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{{
		ID:         "p-custom",
		Name:       "Профиль 1",
		Enabled:    true,
		TargetMode: TargetNative,
		TargetID:   "awg10",
		Filters:    DefaultFilters(),
	}}
	cfg.ActiveProfileID = "p-custom"
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}

	res, err := s.Apply(context.Background(), ApplyRequest{
		Action:   "swap",
		Endpoint: "162.159.192.43:903",
		Colo:     "HEL",
		Mode:     TargetNative,
		TargetID: "awg10",
	})
	if err != nil {
		t.Fatalf("Apply swap: %v", err)
	}
	if res.Tunnel == nil || res.Tunnel.Name != "WARP HEL" {
		t.Fatalf("ожидалось переименование карточки в WARP HEL, получили %+v", res.Tunnel)
	}
	if got := s.d.Store.Config().Profiles[0].Name; got != "Профиль 1" {
		t.Fatalf("пользовательское имя профиля «Профиль 1» не должно меняться, получили %q", got)
	}
}

func TestStore_InnerAccountRoundTrip(t *testing.T) {
	dir := t.TempDir()
	st, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	inner := &Account{
		ID:            "inner-1",
		Token:         "tok-in",
		PrivateKey:    "priv-in",
		PublicKey:     "pub-in",
		PeerPublicKey: WarpPeerPublicKey,
		AddressV4:     "172.16.0.3",
	}
	if err := st.SetInnerAccount(inner); err != nil {
		t.Fatalf("SetInnerAccount: %v", err)
	}
	reloaded, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	got := reloaded.InnerAccount()
	if got == nil || got.ID != "inner-1" || got.PrivateKey != "priv-in" || got.AddressV4 != "172.16.0.3" {
		t.Fatalf("перезагруженный innerAccount не совпал: %+v", got)
	}
	if err := reloaded.SetInnerAccount(nil); err != nil {
		t.Fatal(err)
	}
	if reloaded.InnerAccount() != nil {
		t.Fatalf("после удаления InnerAccount должен быть nil")
	}
}

func TestDeriveWarpTunnelName_WarpInWarp(t *testing.T) {
	if got, ok := DeriveWarpTunnelName("WARP-in-WARP", "fra"); !ok || got != "WARP-in-WARP FRA" {
		t.Fatalf("WARP-in-WARP -> %q, %v", got, ok)
	}
	if got, ok := DeriveWarpTunnelName("WARP-in-WARP HEL", "ams"); !ok || got != "WARP-in-WARP AMS" {
		t.Fatalf("WARP-in-WARP HEL -> %q, %v", got, ok)
	}
}

func TestSaveConfig_PreservesCustomSignature(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := s.d.Store.Config()
	cfg.AWG = AWGParams{
		SignatureProfile: SignatureCustom,
		Jc:               5,
		Jmin:             10,
		Jmax:             80,
		I1:               "<b 0xdeadbeef><r 8>",
		I2:               "<t>",
	}
	saved, err := s.SaveConfig(context.Background(), cfg)
	if err != nil {
		t.Fatalf("SaveConfig custom: %v", err)
	}
	if saved.AWG.SignatureProfile != SignatureCustom || saved.AWG.I1 != "<b 0xdeadbeef><r 8>" || saved.AWG.I2 != "<t>" {
		t.Fatalf("I1/I2 должны сохраниться без перезаписи: %+v", saved.AWG)
	}

	cfg.AWG.I1 = "<b invalidhex>"
	if _, err := s.SaveConfig(context.Background(), cfg); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("ожидался ErrInvalidInput для битой CPS I1, получили %v", err)
	}
}

func TestStartScan_ViaWarpTunnel_UsesInnerAccountAndConcurrency1(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{
			"id": "dev-inner",
			"token": "tok-inner",
			"warp_enabled": true,
			"config": {"client_id": "AQID", "peers": [{"public_key": "` + WarpPeerPublicKey + `"}], "interface": {"addresses": {"v4": "172.16.0.2"}}}
		}`))
	}))
	defer srv.Close()
	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = srv.URL, ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = origBase, origAlt })

	s, runner, tun, _ := newTestService(t)
	s.d.HTTP = func(string) (*http.Client, error) { return srv.Client(), nil }
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg10")] = &TunnelRef{
		Mode:           TargetNative,
		ID:             "awg10",
		Name:           "WARP HEL",
		Iface:          "nwg1",
		Endpoint:       "162.159.192.255:880",
		AddressV4:      "172.16.0.10",
		LocalPublicKey: "pub", // совпадает с основным аккаунтом — должен создаться InnerAccount
		PeerPublicKey:  WarpPeerPublicKey,
		IsWarp:         true,
		Running:        true,
	}
	tun.mu.Unlock()
	runner.hits = []Hit{{Endpoint: "162.159.193.1:2408", PingMs: 45, Colo: "FRA", Loc: "DE", Warp: "on"}}

	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}, Ifname: "nwg1", MaxHits: 5}); err != nil {
		t.Fatalf("StartScan: %v", err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if !s.ScanSnapshot().Running && s.ScanSnapshot().Done > 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	st := s.State()
	if st.Scan.Running || st.Scan.Error != "" {
		t.Fatalf("ожидался успешный скан через WARP, got %+v", st.Scan)
	}
	if !st.HasInnerAccount {
		t.Fatalf("ожидалось появление InnerAccount при скане через WARP")
	}
	runner.mu.Lock()
	defer runner.mu.Unlock()
	if len(runner.calls) != 1 {
		t.Fatalf("ожидался 1 запуск runner, получили %d", len(runner.calls))
	}
	call := runner.calls[0]
	if call.Concurrency != 1 {
		t.Fatalf("ожидалась Concurrency=1 внутри WARP, получили %d", call.Concurrency)
	}
	if call.PrivateKey == st.Account.ID || call.PrivateKey == "cHJpdg==" {
		t.Fatalf("внутренний скан не должен использовать ключ внешнего туннеля")
	}
	if len(call.ExcludeEndpoints) == 0 || call.ExcludeEndpoints[0] != "162.159.192.255" {
		t.Fatalf("в ExcludeEndpoints должен попасть IP внешнего WARP, получили %v", call.ExcludeEndpoints)
	}
	if call.TunnelIP == "172.16.0.10" {
		t.Fatalf("TunnelIP не должен пересекаться с внешним туннелем")
	}
}

func TestApplyCreate_WarpInWarp_MTU1220AndMultiAutopilot(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{
			"id": "dev-inner-2",
			"token": "tok-inner-2",
			"warp_enabled": true,
			"config": {"client_id": "AQID", "peers": [{"public_key": "` + WarpPeerPublicKey + `"}], "interface": {"addresses": {"v4": "172.16.0.2"}}}
		}`))
	}))
	defer srv.Close()
	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = srv.URL, ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = origBase, origAlt })

	s, _, tun, _ := newTestService(t)
	s.d.HTTP = func(string) (*http.Client, error) { return srv.Client(), nil }
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg50")] = &TunnelRef{
		Mode:           TargetNative,
		ID:             "awg50",
		Name:           "WARP HEL",
		Iface:          "nwg3",
		Endpoint:       "162.159.192.255:880",
		AddressV4:      "172.16.0.10",
		LocalPublicKey: "pub",
		PeerPublicKey:  WarpPeerPublicKey,
		IsWarp:         true,
		Running:        true,
	}
	tun.mu.Unlock()

	cfg := s.d.Store.Config()
	cfg.ProfileMode = ProfileModeSingle
	cfg.Profiles = []Profile{{
		ID: "p-outer", Name: "WARP HEL", Enabled: true, TargetMode: TargetNative, TargetID: "awg50", Filters: DefaultFilters(),
	}}
	cfg.ActiveProfileID = "p-outer"
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}

	// Kernel AWG должен быть запрещён для WARP-in-WARP
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Endpoint: "162.159.193.1:2408", Mode: TargetKernel, ViaMode: TargetNative, ViaID: "awg50",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("TargetKernel для WARP-in-WARP должен отвергаться ErrInvalidInput, got %v", err)
	}
	// Native WG с plain WireGuard тоже запрещён (Native WG требует параметры AWG)
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Endpoint: "162.159.193.1:2408", Mode: TargetNative, Protocol: ProtocolWG, ViaMode: TargetNative, ViaID: "awg50",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("TargetNative + ProtocolWG должен отвергаться ErrInvalidInput, got %v", err)
	}

	res, err := s.Apply(context.Background(), ApplyRequest{
		Action:          "create",
		Endpoint:        "162.159.193.1:2408",
		Colo:            "FRA",
		Mode:            TargetNative,
		Name:            "WARP-in-WARP FRA",
		Protocol:        ProtocolAWG,
		ViaMode:         TargetNative,
		ViaID:           "awg50",
		EnableAutopilot: true,
	})
	if err != nil {
		t.Fatalf("Apply WARP-in-WARP create: %v", err)
	}
	if res.Tunnel == nil || len(tun.created) != 1 {
		t.Fatalf("ожидалось создание туннеля, got %+v", res)
	}
	conf := tun.created[0]
	if !strings.Contains(conf, "MTU = 1220\n") {
		t.Fatalf("для WARP-in-WARP ожидался MTU = 1220, конфиг:\n%s", conf)
	}
	if strings.Contains(conf, "PrivateKey = cHJpdg==\n") {
		t.Fatalf("WARP-in-WARP не должен переиспользовать приватный ключ внешнего туннеля")
	}
	if tun.createdOpts[0].ViaMode != TargetNative || tun.createdOpts[0].ViaID != "awg50" {
		t.Fatalf("ожидались CreateOptions{native, awg50}, got %+v", tun.createdOpts[0])
	}
	afterCfg := s.d.Store.Config()
	if afterCfg.ProfileMode != ProfileModeMulti {
		t.Fatalf("включение автопилота на WARP-in-WARP должно переключать в multi-режим, не выключая внешний профиль")
	}
	if len(afterCfg.Profiles) != 2 || !afterCfg.Profiles[0].Enabled || !afterCfg.Profiles[1].Enabled {
		t.Fatalf("оба профиля автопилота должны остаться активными: %+v", afterCfg.Profiles)
	}

	// Системный + ProtocolWG для WARP-in-WARP разрешён и генерирует plain WG с MTU 1220
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action:   "create",
		Endpoint: "162.159.193.2:2408",
		Mode:     TargetSystem,
		Protocol: ProtocolWG,
		ViaMode:  TargetNative,
		ViaID:    "awg50",
	}); err != nil {
		t.Fatalf("TargetSystem + ProtocolWG для WARP-in-WARP: %v", err)
	}
	sysConf := tun.created[1]
	if !strings.Contains(sysConf, "MTU = 1220\n") || strings.Contains(sysConf, "Jc =") {
		t.Fatalf("ожидался plain WG конфиг с MTU 1220 без Jc, got:\n%s", sysConf)
	}
}

func TestWatchdog_WarpInWarp_WaitsForOuterAndScansViaOuter(t *testing.T) {
	s, runner, tun, prober := newTestService(t)
	if err := s.d.Store.SetInnerAccount(&Account{
		ID: "in-1", Token: "t", PrivateKey: "aW5uZXItcHJpdi1rZXk=", PublicKey: "pub-inner",
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.3",
	}); err != nil {
		t.Fatal(err)
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg50")] = &TunnelRef{
		Mode: TargetNative, ID: "awg50", Name: "WARP HEL", Iface: "nwg3",
		Endpoint: "162.159.192.255:880", AddressV4: "172.16.0.10",
		LocalPublicKey: "pub", PeerPublicKey: WarpPeerPublicKey,
		IsWarp: true, Running: true,
	}
	tun.refs[key(TargetNative, "awg60")] = &TunnelRef{
		Mode: TargetNative, ID: "awg60", Name: "WARP-in-WARP FRA", Iface: "nwg4",
		Endpoint: "162.159.193.1:2408", AddressV4: "172.16.0.3",
		LocalPublicKey: "pub-awg60", PeerPublicKey: WarpPeerPublicKey,
		IsWarp: true, Running: true,
		ViaMode: TargetNative, ViaTunnelID: "awg50", ViaIface: "nwg3",
		ViaLabel: "WARP HEL", ViaEndpoint: "162.159.192.255:880", ViaRunning: false,
	}
	tun.mu.Unlock()

	p := Profile{
		ID: "p-in", Name: "WARP-in-WARP FRA", Enabled: true,
		TargetMode: TargetNative, TargetID: "awg60",
		Filters: DefaultFilters(), FailThreshold: 1, CooldownSec: 10,
	}
	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)
	s.mu.Lock()
	wsDirect := *s.watch["p-in"]
	s.mu.Unlock()
	if wsDirect.State != WatchTargetStopped || !strings.Contains(wsDirect.Message, "внешний туннель") {
		t.Fatalf("при выключенном внешнем WARP сторож должен ждать, got %+v", wsDirect)
	}

	// Включаем внешний туннель, эмулируем отказ внутреннего -> swap должен сканить через nwg3 и ключом InnerAccount.
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg60")].ViaRunning = true
	tun.mu.Unlock()
	prober.mu.Lock()
	prober.queue = []TraceResult{
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "AMS", Loc: "NL", Warp: "on", LatencyMs: 42},
	}
	prober.mu.Unlock()
	runner.hits = []Hit{{Endpoint: "162.159.193.9:1002", PingMs: 42, Colo: "AMS", Loc: "NL", Warp: "on"}}

	s.checkOnce(context.Background(), p, st)
	runner.mu.Lock()
	defer runner.mu.Unlock()
	if len(runner.calls) != 1 {
		t.Fatalf("ожидался 1 запуск сканера при подмене, получили %d", len(runner.calls))
	}
	if runner.calls[0].Ifname != "nwg3" || runner.calls[0].Concurrency != 1 {
		t.Fatalf("ожидался скан через внешний интерфейс nwg3 (Concurrency=1), получили %+v", runner.calls[0])
	}
	if runner.calls[0].PrivateKey != "aW5uZXItcHJpdi1rZXk=" {
		t.Fatalf("ожидался ключ InnerAccount, получили %q", runner.calls[0].PrivateKey)
	}

	// Собственный ключ целевого каскада конфликтом не считается: каскады, созданные
	// на ключе второго слота, иначе остались бы без автоподмены.
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg60")].LocalPublicKey = "pub-inner"
	tun.mu.Unlock()
	prober.mu.Lock()
	prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	prober.mu.Unlock()
	runner.mu.Unlock()
	s.checkOnce(context.Background(), p, &watcherState{})
	runner.mu.Lock()
	if len(runner.calls) != 2 || runner.calls[1].PrivateKey != "aW5uZXItcHJpdi1rZXk=" || runner.calls[1].Ifname != "nwg3" {
		t.Fatalf("каскад на ключе второго слота должен сканироваться им же через внешний туннель: %+v", runner.calls)
	}

	// Тот же ключ у соседнего туннеля — уже конфликт.
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg61")] = &TunnelRef{Mode: TargetNative, ID: "awg61", Name: "Сосед",
		IsWarp: true, Running: true, LocalPublicKey: "pub-inner"}
	tun.mu.Unlock()
	prober.mu.Lock()
	prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	prober.mu.Unlock()
	runner.mu.Unlock()
	s.checkOnce(context.Background(), p, &watcherState{})
	runner.mu.Lock()
	if len(runner.calls) != 2 {
		t.Fatalf("каскад не должен сканировать ключом соседнего туннеля, calls=%d", len(runner.calls))
	}
}

// exclude_endpoints сканер принимает только как ipv4[:port]; имя или IPv6
// внешнего туннеля в этом списке отвергали бы весь скан.
func TestEndpointIPv4(t *testing.T) {
	for in, want := range map[string]string{
		"162.159.192.1:2408":               "162.159.192.1",
		"162.159.192.1":                    "162.159.192.1",
		"engage.cloudflareclient.com:2408": "",
		"[2606:4700:d0::a29f:c001]:2408":   "",
		"":                                 "",
	} {
		if got := endpointIPv4(in); got != want {
			t.Errorf("endpointIPv4(%q) = %q, want %q", in, got, want)
		}
	}
}

// Сигнатура до 1500 байт принималась до появления каскада; сохранённые
// I1..I5 такого размера не должны начать отвергаться.
func TestCPSToRaw_Limit(t *testing.T) {
	if _, err := CPSToRaw("<r 1500>"); err != nil {
		t.Fatalf("1500 байт: %v", err)
	}
	if _, err := CPSToRaw("<r 1501>"); err == nil {
		t.Fatal("1501 байт принят")
	}
}

// Рядовая проверка живого туннеля имя не трогает: переименование — только
// вместе с подменой узла, иначе узел, гуляющий между колокейшнами, давал бы
// запись в конфигурацию роутера на каждой проверке.
func TestWatchdog_HealthyCheckDoesNotRename(t *testing.T) {
	s, r, tun, _ := newTestService(t)
	p := testProfile()
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	cfg.ActiveProfileID = p.ID
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}
	s.checkOnce(context.Background(), p, &watcherState{})
	if len(tun.renames) != 0 || len(tun.swaps) != 0 || len(r.calls) != 0 {
		t.Fatalf("здоровая проверка: renames=%v swaps=%v scans=%d", tun.renames, tun.swaps, len(r.calls))
	}
}

// Автоподмена не сканирует ключом работающего WARP-туннеля (ни через сам
// туннель, ни в обход через WAN — Cloudflare рвёт сессию) и не регистрирует
// второй слот без пользователя; при наличии свободного InnerAccount скан идёт через nwg5.
func TestWatchdog_SwapDoesNotScanThroughWarpWithItsOwnKey(t *testing.T) {
	s, r, tun, pr := newTestService(t)
	tun.refs[key(TargetNative, "awg11")] = &TunnelRef{Mode: TargetNative, ID: "awg11", Name: "WARP HEL",
		Iface: "nwg5", Endpoint: "162.159.193.7:2408", IsWarp: true, Running: true, LocalPublicKey: "pub"}
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
	pr.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	p := testProfile()
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	cfg.ActiveProfileID = p.ID
	cfg.ScanInterface = "nwg5"
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}
	s.checkOnce(context.Background(), p, &watcherState{})
	if len(r.calls) != 0 || len(tun.swaps) != 0 {
		t.Fatalf("без свободного слота скан/подмена занятым ключом недопустимы: calls=%d swaps=%d", len(r.calls), len(tun.swaps))
	}
	if s.d.Store.InnerAccount() != nil {
		t.Fatal("второй слот зарегистрирован без пользователя")
	}
	if ws := s.State().Watch; len(ws) != 1 || !strings.Contains(ws[0].Message, "WARP HEL") {
		t.Fatalf("ожидалось сообщение о занятости ключа туннелем WARP HEL, got %+v", ws)
	}

	privInner, pubInner, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetInnerAccount(&Account{
		ID: "in-free", Token: "tok-in", PrivateKey: privInner, PublicKey: pubInner,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.5",
	}); err != nil {
		t.Fatal(err)
	}
	pr.mu.Lock()
	pr.queue = []TraceResult{
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 40},
	}
	pr.mu.Unlock()
	s.checkOnce(context.Background(), p, &watcherState{})
	if len(r.calls) != 1 {
		t.Fatalf("со свободным вторым слотом ожидался один скан, calls=%d", len(r.calls))
	}
	if r.calls[0].Ifname != "nwg5" || r.calls[0].PrivateKey != privInner {
		t.Fatalf("ожидался скан через nwg5 ключом InnerAccount (%s), получили ifname=%q priv=%q", privInner, r.calls[0].Ifname, r.calls[0].PrivateKey)
	}
	if len(tun.swaps) != 1 {
		t.Fatalf("ожидалась подмена endpoint после скана со свободным слотом, swaps=%v", tun.swaps)
	}
}

// Сканер и туннель каскада шлют одну и ту же сигнатуру: пакет, который не
// помещается во внешний туннель, подгоняется в обоих местах одинаково.
func TestFitSignature(t *testing.T) {
	in := AWGParams{SignatureProfile: "custom", I1: "<r 1500>", I2: "<b 0xdead><r 4>"}
	out, err := fitSignature(in, nestedSignatureMax)
	if err != nil {
		t.Fatal(err)
	}
	raw, err := CPSToRaw(out.I1)
	if err != nil || len(raw) != nestedSignatureMax {
		t.Fatalf("I1 после подгонки: %d байт, err=%v", len(raw), err)
	}
	if again, _ := CPSToRaw(out.I1); string(again) != string(raw) {
		t.Fatal("подогнанный пакет должен быть постоянным: сканер и туннель шлют одно и то же")
	}
	if out.I2 != in.I2 {
		t.Fatalf("пакет в пределах изменён: %q", out.I2)
	}
}

// I1..I5 под именованным пресетом уходят в .conf как есть — негодная запись
// должна отвергаться, а не доезжать до импорта.
func TestValidateOverrideAWG_NamedProfileChecksPackets(t *testing.T) {
	if _, err := validateOverrideAWG(AWGParams{SignatureProfile: "dns", I1: "<zz 1>"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("негодный I1 под пресетом принят: %v", err)
	}
	if _, err := validateOverrideAWG(AWGParams{SignatureProfile: "dns", I1: "<b 0xdead>"}); err != nil {
		t.Fatalf("годный I1 отвергнут: %v", err)
	}
}

// Сохранение того же пресета без пакетов (интерфейс их не шлёт) оставляет
// прежнюю сигнатуру, а не выдаёт новую.
func TestSaveConfig_SamePresetKeepsSignature(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := s.d.Store.Config()
	cfg.AWG.SignatureProfile = "dns"
	cfg.AWG.I1, cfg.AWG.I2, cfg.AWG.I3, cfg.AWG.I4, cfg.AWG.I5 = "", "", "", "", ""
	first, err := s.SaveConfig(context.Background(), cfg)
	if err != nil || first.AWG.I1 == "" {
		t.Fatalf("первое сохранение: I1=%q err=%v", first.AWG.I1, err)
	}
	again := first
	again.AWG.I1, again.AWG.I2, again.AWG.I3, again.AWG.I4, again.AWG.I5 = "", "", "", "", ""
	second, err := s.SaveConfig(context.Background(), again)
	if err != nil {
		t.Fatal(err)
	}
	if second.AWG.I1 != first.AWG.I1 {
		t.Fatal("тот же пресет получил новую сигнатуру")
	}
}

// Готовый второй слот не перезаписывается (на его ключе работают каскады),
// а без основной учётной записи слот не регистрируется.
func TestEnsureDistinctAccount_NeverOverwritesSlot(t *testing.T) {
	s, _, _, _ := newTestService(t)
	registered := 0
	s.d.HTTP = func(string) (*http.Client, error) {
		registered++
		return nil, errors.New("сеть в тесте недоступна")
	}
	if err := s.d.Store.SetInnerAccount(&Account{ID: "in-1", Token: "t", PrivateKey: "aW5uZXI=", PublicKey: "pub-inner"}); err != nil {
		t.Fatal(err)
	}
	// Основной ключ "pub" исключён вызывающим, второй совпал с внешним.
	if _, err := s.ensureDistinctAccount(context.Background(), "nwg3", "pub", "pub-inner"); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("ожидался отказ, err=%v", err)
	}
	if in := s.d.Store.InnerAccount(); in == nil || in.PublicKey != "pub-inner" || registered != 0 {
		t.Fatalf("слот изменён или была попытка регистрации: %+v registered=%d", in, registered)
	}
	if err := s.d.Store.SetAccount(nil); err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetInnerAccount(nil); err != nil {
		t.Fatal(err)
	}
	if _, err := s.ensureDistinctAccount(context.Background(), "nwg3", "x"); !errors.Is(err, ErrNoAccount) || registered != 0 {
		t.Fatalf("без основной записи: err=%v registered=%d", err, registered)
	}
}

// Автоподмена каскада не регистрирует учётную запись сама: без готовой записи
// с ключом, отличным от внешнего туннеля, подмена отказывает с объяснением.
func TestWatchdog_CascadeSwapNeverRegisters(t *testing.T) {
	s, runner, tun, prober := newTestService(t)
	registered := 0
	s.d.HTTP = func(string) (*http.Client, error) {
		registered++
		return nil, errors.New("сеть в тесте недоступна")
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg50")] = &TunnelRef{Mode: TargetNative, ID: "awg50", Name: "WARP HEL", Iface: "nwg3",
		Endpoint: "162.159.192.255:880", IsWarp: true, Running: true, LocalPublicKey: "pub"}
	tun.refs[key(TargetNative, "awg60")] = &TunnelRef{Mode: TargetNative, ID: "awg60", Name: "WARP-in-WARP FRA",
		Iface: "nwg4", Endpoint: "162.159.193.1:2408", LocalPublicKey: "old-inner", IsWarp: true, Running: true,
		ViaMode: TargetNative, ViaTunnelID: "awg50", ViaIface: "nwg3", ViaLabel: "WARP HEL",
		ViaEndpoint: "162.159.192.255:880", ViaRunning: true}
	tun.mu.Unlock()
	prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	p := Profile{ID: "p-in", Name: "WARP-in-WARP FRA", Enabled: true, TargetMode: TargetNative, TargetID: "awg60",
		Filters: DefaultFilters(), FailThreshold: 1, CooldownSec: 10}
	s.checkOnce(context.Background(), p, &watcherState{})
	if registered != 0 || s.d.Store.InnerAccount() != nil {
		t.Fatalf("автоподмена зарегистрировала учётную запись: registered=%d", registered)
	}
	if len(runner.calls) != 0 || len(tun.swaps) != 0 {
		t.Fatalf("скан внешним ключом через внешний туннель: scans=%d swaps=%v", len(runner.calls), tun.swaps)
	}
}

func confPrivateKey(conf string) string {
	for _, line := range strings.Split(conf, "\n") {
		if k, v, ok := strings.Cut(line, "="); ok && strings.TrimSpace(k) == "PrivateKey" {
			return strings.TrimSpace(v)
		}
	}
	return ""
}

// Каждый создаваемый туннель получает свою учётную запись WARP: общий ключ у
// нескольких туннелей Cloudflare не обслуживает (#1192).
func TestApplyCreate_AccountPerTunnel(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	api := apiOf(t)
	primary := s.d.Store.Account()
	for i := 0; i < 2; i++ {
		if _, err := s.Apply(context.Background(), ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative, AddressV4: "172.16.0.9",
		}); err != nil {
			t.Fatalf("create %d: %v", i, err)
		}
	}
	k0, k1 := confPrivateKey(tun.created[0]), confPrivateKey(tun.created[1])
	if k0 == "" || k1 == "" || k0 == k1 || k0 == primary.PrivateKey || k1 == primary.PrivateKey {
		t.Fatalf("у туннелей должны быть разные ключи, отличные от основной записи")
	}
	if !strings.Contains(tun.created[0], "Address = 172.16.0.9") {
		t.Fatalf("адрес из запроса не попал в конфиг: %q", tun.created[0])
	}
	accts := s.d.Store.TunnelAccounts()
	if len(accts) != 2 || accts[0].TunnelID != "new0" || accts[1].TunnelID != "new1" || accts[0].TunnelMode != TargetNative {
		t.Fatalf("учётные записи туннелей: %+v", accts)
	}
	if a := s.d.Store.Account(); a == nil || a.PrivateKey != primary.PrivateKey {
		t.Fatal("основная учётная запись изменена")
	}
	if reg, _ := api.counts(); reg != 2 {
		t.Fatalf("регистраций: %d, ожидалось 2", reg)
	}
	// Записи переживают перезапуск.
	st2, err := NewStore(filepath.Dir(s.d.Store.path), plainCipher{})
	if err != nil || len(st2.TunnelAccounts()) != 2 || st2.TunnelAccounts()[1].PrivateKey != k1 {
		t.Fatalf("записи туннелей после перечитывания: %v", err)
	}
}

// Туннель не создался — регистрация, заведённая под него, снимается.
func TestApplyCreate_FailureDropsRegistration(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	api := apiOf(t)
	tun.createErr = errors.New("роутер отказал")
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
	}); err == nil {
		t.Fatal("ожидалась ошибка создания")
	}
	if deleted := api.waitDeleted(t, 1); len(deleted) != 1 || deleted[0] != "dev-1" {
		t.Fatalf("регистрация не снята: %v", deleted)
	}
	if n := len(s.d.Store.TunnelAccounts()); n != 0 {
		t.Fatalf("сохранено записей: %d", n)
	}
}

// Учётная запись удалённого управляемого туннеля снимается при следующем
// создании; запись системного туннеля не трогается, даже если его не видно.
func TestApplyCreate_CollectsAccountsOfDeletedTunnels(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	api := apiOf(t)
	mk := func(mode TargetMode) {
		t.Helper()
		if _, err := s.Apply(context.Background(), ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: mode,
		}); err != nil {
			t.Fatal(err)
		}
	}
	mk(TargetNative) // new0, dev-1
	mk(TargetSystem) // new1, dev-2
	tun.mu.Lock()
	delete(tun.refs, key(TargetNative, "new0"))
	delete(tun.refs, key(TargetSystem, "new1"))
	tun.mu.Unlock()
	mk(TargetNative) // new2, dev-3
	if deleted := api.waitDeleted(t, 1); len(deleted) != 1 || deleted[0] != "dev-1" {
		t.Fatalf("ожидалось снятие только dev-1, got %v", deleted)
	}
	var ids []string
	for _, a := range s.d.Store.TunnelAccounts() {
		ids = append(ids, string(a.TunnelMode)+":"+a.TunnelID)
	}
	if strings.Join(ids, ",") != "system:new1,native:new2" {
		t.Fatalf("остались записи: %v", ids)
	}
}

// Лицензия WARP+ основной записи переносится на учётную запись туннеля.
func TestApplyCreate_CarriesLicense(t *testing.T) {
	s, _, _, _ := newTestService(t)
	api := apiOf(t)
	acct := s.d.Store.Account()
	acct.License = "lic-key"
	if err := s.d.Store.SetAccount(acct); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
	}); err != nil {
		t.Fatal(err)
	}
	api.mu.Lock()
	licensed := append([]string(nil), api.licensed...)
	api.mu.Unlock()
	if len(licensed) != 1 || licensed[0] != "/reg/dev-1/account" {
		t.Fatalf("лицензия применена к: %v", licensed)
	}
}

func TestApply_Swap_PropagatesScannerAWGAndRejectsNativeWGWithPlainWG(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	ctx := context.Background()
	cfg := s.d.Store.Config()
	cfg.AWG = AWGParams{
		Jc:               7,
		Jmin:             33,
		Jmax:             99,
		SignatureProfile: SignatureCustom,
		I1:               "<b 0xdeadbeef>",
	}
	if err := s.d.Store.SetAWG(cfg.AWG); err != nil {
		t.Fatal(err)
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg50")] = &TunnelRef{
		Mode: TargetNative, ID: "awg50", Name: "WARP HEL", Iface: "nwg3",
		Endpoint: "162.159.192.1:2408", PeerPublicKey: WarpPeerPublicKey,
		IsWarp: true, Running: true,
	}
	tun.refs[key(TargetNative, "awg60")] = &TunnelRef{
		Mode: TargetNative, ID: "awg60", Name: "WARP-in-WARP FRA", Iface: "nwg4",
		Endpoint: "162.159.193.1:2408", PeerPublicKey: WarpPeerPublicKey,
		IsWarp: true, Running: true, ViaIface: "nwg3",
	}
	tun.mu.Unlock()

	if _, err := s.Apply(ctx, ApplyRequest{
		Action:   "swap",
		Endpoint: "162.159.192.198:1002",
		Mode:     TargetNative,
		TargetID: "awg50",
		Protocol: ProtocolAWG,
	}); err != nil {
		t.Fatalf("Apply swap awg50: %v", err)
	}
	if len(tun.swapOpts) != 1 || tun.swapOpts[0].Protocol != ProtocolAWG ||
		tun.swapOpts[0].AWG.Jc != 7 || tun.swapOpts[0].AWG.Jmin != 33 ||
		tun.swapOpts[0].AWG.Jmax != 99 || tun.swapOpts[0].AWG.I1 != "<b 0xdeadbeef>" {
		t.Fatalf("SwapOptions от сканера не дошли до SwapEndpoint: %+v", tun.swapOpts)
	}

	// Каскадный WARP-in-WARP обязан усекать сигнатуру > 1200 байт и при swap.
	bigAWG := AWGParams{Jc: 5, Jmin: 24, Jmax: 80, SignatureProfile: SignatureCustom, I1: "<r 1300>"}
	if _, err := s.Apply(ctx, ApplyRequest{
		Action:   "swap",
		Endpoint: "162.159.193.9:1002",
		Mode:     TargetNative,
		TargetID: "awg60",
		Protocol: ProtocolAWG,
		AWG:      &bigAWG,
	}); err != nil {
		t.Fatalf("Apply swap awg60: %v", err)
	}
	if len(tun.swapOpts) != 2 {
		t.Fatalf("ожидалось 2 swap, получили %d", len(tun.swapOpts))
	}
	raw, err := CPSToRaw(tun.swapOpts[1].AWG.I1)
	if err != nil || len(raw) > nestedSignatureMax {
		t.Fatalf("сигнатура I1 для каскадного swap не усечена до <= %d байт: len=%d err=%v", nestedSignatureMax, len(raw), err)
	}

	// NativeWG + plain WG должен отвергаться до вызова SwapEndpoint.
	if _, err := s.Apply(ctx, ApplyRequest{
		Action:   "swap",
		Endpoint: "162.159.192.200:2408",
		Mode:     TargetNative,
		TargetID: "awg50",
		Protocol: ProtocolWG,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("ожидалась ErrInvalidInput для NativeWG + WG, получили %v", err)
	}
	if len(tun.swapOpts) != 2 {
		t.Fatalf("отклонённый swap не должен вызывать TunnelOps.SwapEndpoint")
	}
}

func TestWatchdog_Swap_PropagatesScannerAWG(t *testing.T) {
	s, runner, tun, prober := newTestService(t)
	awg := AWGParams{
		Jc:               6,
		Jmin:             45,
		Jmax:             88,
		SignatureProfile: SignatureCustom,
		I1:               "<b 0xcafe>",
	}
	if err := s.d.Store.SetAWG(awg); err != nil {
		t.Fatal(err)
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg50")] = &TunnelRef{
		Mode: TargetNative, ID: "awg50", Name: "WARP HEL", Iface: "nwg3",
		Endpoint: "162.159.192.1:2408", PeerPublicKey: WarpPeerPublicKey,
		IsWarp: true, Running: true,
	}
	tun.mu.Unlock()
	prober.mu.Lock()
	prober.queue = []TraceResult{
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "AMS", Loc: "NL", Warp: "on", LatencyMs: 28},
	}
	prober.mu.Unlock()
	runner.hits = []Hit{{Endpoint: "162.159.192.99:1002", PingMs: 28, Colo: "AMS", Loc: "NL", Warp: "on"}}

	f := DefaultFilters()
	f.ExcludeColos = []string{"DME"}
	p := Profile{
		ID: "p-main", Name: "WARP HEL", Enabled: true,
		TargetMode: TargetNative, TargetID: "awg50",
		Filters: f, FailThreshold: 1, CooldownSec: 10,
	}
	s.checkOnce(context.Background(), p, &watcherState{})
	if len(tun.swapOpts) != 1 || tun.swapOpts[0].Protocol != ProtocolAWG ||
		tun.swapOpts[0].AWG.Jc != 6 || tun.swapOpts[0].AWG.Jmin != 45 ||
		tun.swapOpts[0].AWG.Jmax != 88 || tun.swapOpts[0].AWG.I1 != "<b 0xcafe>" {
		t.Fatalf("автопилот не передал обфускацию сканера в SwapEndpoint: %+v", tun.swapOpts)
	}
}

func TestNormalizeContentPadding(t *testing.T) {
	valid := map[string]string{
		"":           "",
		"   ":        "",
		"0":          "0",
		"32":         "32",
		"10-100":     "10-100",
		" 10 - 100 ": "10-100",
		"0-65535":    "0-65535",
		"50-50":      "50-50",
	}
	for in, want := range valid {
		got, err := NormalizeContentPadding(in)
		if err != nil {
			t.Fatalf("NormalizeContentPadding(%q): %v", in, err)
		}
		if got != want {
			t.Fatalf("NormalizeContentPadding(%q) = %q, want %q", in, got, want)
		}
	}
	for _, bad := range []string{"100-10", "65536", "10-65536", "-5", "abc", "1-2-3"} {
		if _, err := NormalizeContentPadding(bad); !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("NormalizeContentPadding(%q) = %v, want ErrInvalidInput", bad, err)
		}
	}
}

func TestBuildConfWithOptions_AWG3AndSafeWARP(t *testing.T) {
	acct := &Account{
		PrivateKey:    "privkey",
		PeerPublicKey: WarpPeerPublicKey,
		AddressV4:     "172.16.0.2/32",
	}
	awg := AWGParams{
		Jc:             5,
		Jmin:           20,
		Jmax:           80,
		I1:             "<b 0x0102>",
		TimingJitter:   true,
		ContentPadding: "10-100",
	}

	full := BuildConfWithOptions(acct, awg, ProtocolAWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    true,
		RangeKeepalive: true,
	})
	for _, want := range []string{
		"ContentPaddingAddition = 10-100",
		"RekeyAfterTime = 100-120",
		"RekeyTimeout = 3-7",
		"RejectAfterTime = 150-180",
		"KeepaliveTimeout = 5-15",
		"MaxHandshakeAttempts = 15-20",
		"PersistentKeepalive = 25-35",
		"S1 = 0", "S2 = 0", "H1 = 1", "H4 = 4",
	} {
		if !strings.Contains(full, want) {
			t.Fatalf("kernel/export conf missing %q:\n%s", want, full)
		}
	}
	for _, forbidden := range []string{"HeaderProtectionKey", "RandomTrailers", "DisableCookies"} {
		if strings.Contains(full, forbidden) {
			t.Fatalf("WARP conf must never contain %q:\n%s", forbidden, full)
		}
	}

	ndms3 := BuildConfWithOptions(acct, awg, ProtocolAWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    true,
		RangeKeepalive: false,
	})
	if !strings.Contains(ndms3, "ContentPaddingAddition = 10-100") || !strings.Contains(ndms3, "PersistentKeepalive = 25\n") {
		t.Fatalf("NDMS ASC3 conf must keep scalar keepalive=25 and include AWG3:\n%s", ndms3)
	}

	ndms2 := BuildConfWithOptions(acct, awg, ProtocolAWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    false,
		RangeKeepalive: false,
	})
	for _, omitted := range []string{"ContentPaddingAddition", "RekeyAfterTime", "25-35"} {
		if strings.Contains(ndms2, omitted) {
			t.Fatalf("ASC2 conf must omit %q:\n%s", omitted, ndms2)
		}
	}

	wgConf := BuildConfWithOptions(acct, awg, ProtocolWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    true,
		RangeKeepalive: true,
	})
	if strings.Contains(wgConf, "Jc =") || strings.Contains(wgConf, "ContentPaddingAddition") || !strings.Contains(wgConf, "PersistentKeepalive = 25\n") {
		t.Fatalf("ProtocolWG conf must strip all AWG params:\n%s", wgConf)
	}
}

func TestServiceApplyCreate_AWG3FirmwareGating(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	if err := s.d.Store.SetAccount(&Account{
		ID: "acc", PrivateKey: "priv", PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2/32",
	}); err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetAWG(AWGParams{
		SignatureProfile: "quic_initial",
		Jc:               4,
		Jmin:             40,
		Jmax:             70,
		TimingJitter:     true,
		ContentPadding:   "10-100",
	}); err != nil {
		t.Fatal(err)
	}

	asc3 := false
	s.d.SupportsASC3 = func() bool { return asc3 }

	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Mode: TargetKernel, Endpoint: "162.159.192.1:2408", Protocol: ProtocolAWG,
	}); err != nil {
		t.Fatalf("create kernel: %v", err)
	}
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.192.2:2408", Protocol: ProtocolAWG,
	}); err != nil {
		t.Fatalf("create native asc2: %v", err)
	}
	asc3 = true
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.192.3:2408", Protocol: ProtocolAWG,
	}); err != nil {
		t.Fatalf("create native asc3: %v", err)
	}

	if len(tun.created) != 3 {
		t.Fatalf("expected 3 created confs, got %d", len(tun.created))
	}
	if !strings.Contains(tun.created[0], "ContentPaddingAddition = 10-100") || !strings.Contains(tun.created[0], "PersistentKeepalive = 25-35") {
		t.Fatalf("kernel create should have AWG3 + 25-35:\n%s", tun.created[0])
	}
	if strings.Contains(tun.created[1], "ContentPaddingAddition") || !strings.Contains(tun.created[1], "PersistentKeepalive = 25\n") {
		t.Fatalf("native on <5.02 must omit AWG3 and keep 25:\n%s", tun.created[1])
	}
	if !strings.Contains(tun.created[2], "ContentPaddingAddition = 10-100") || !strings.Contains(tun.created[2], "PersistentKeepalive = 25\n") {
		t.Fatalf("native on >=5.02 must include AWG3 padding and keep scalar 25:\n%s", tun.created[2])
	}
}

func TestServiceSaveConfig_ContentPaddingValidation(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := s.d.Store.Config()
	cfg.AWG.ContentPadding = "100-10"
	if _, err := s.SaveConfig(context.Background(), cfg); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for invalid padding, got %v", err)
	}
	cfg.AWG.ContentPadding = " 10 - 100 "
	cfg.AWG.TimingJitter = true
	saved, err := s.SaveConfig(context.Background(), cfg)
	if err != nil {
		t.Fatalf("SaveConfig valid: %v", err)
	}
	if saved.AWG.ContentPadding != "10-100" || !saved.AWG.TimingJitter {
		t.Fatalf("unexpected saved AWG: %+v", saved.AWG)
	}
}

func TestServiceExportConf(t *testing.T) {
	emptyStore, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	emptySvc := New(Deps{Store: emptyStore})
	t.Cleanup(emptySvc.Stop)
	if _, err := emptySvc.ExportConf(context.Background(), ExportRequest{Endpoint: "162.159.192.1:2408"}); !errors.Is(err, ErrNoAccount) {
		t.Fatalf("expected ErrNoAccount without account, got %v", err)
	}

	s, _, tun, _ := newTestService(t)
	if err := s.d.Store.SetAccount(&Account{
		ID: "acc", PrivateKey: "priv", PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2/32",
	}); err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetAWG(AWGParams{
		SignatureProfile: "quic_initial", Jc: 4, Jmin: 40, Jmax: 70, TimingJitter: true, ContentPadding: "10-100",
	}); err != nil {
		t.Fatal(err)
	}
	res, err := s.ExportConf(context.Background(), ExportRequest{
		Endpoint: "162.159.192.10:2408",
		Colo:     "HEL",
		Protocol: ProtocolAWG,
	})
	if err != nil {
		t.Fatalf("ExportConf awg: %v", err)
	}
	if res.Filename != "warp-hel-awg.conf" {
		t.Fatalf("unexpected filename: %q", res.Filename)
	}
	if !strings.Contains(res.Content, "ContentPaddingAddition = 10-100") || !strings.Contains(res.Content, "PersistentKeepalive = 25-35") {
		t.Fatalf("exported conf missing AWG3 fields:\n%s", res.Content)
	}
	if len(tun.created) != 0 {
		t.Fatalf("ExportConf must not create tunnels, created=%d", len(tun.created))
	}
	wgRes, err := s.ExportConf(context.Background(), ExportRequest{
		Endpoint: "162.159.192.10:2408",
		Protocol: ProtocolWG,
	})
	if err != nil {
		t.Fatalf("ExportConf wg: %v", err)
	}
	if wgRes.Filename != "warp-wg.conf" || strings.Contains(wgRes.Content, "ContentPaddingAddition") {
		t.Fatalf("unexpected WG export: %+v", wgRes)
	}
}

func TestBuildConfWithOptions_AWG31FlagsAndKernelGating(t *testing.T) {
	acct := &Account{
		PrivateKey:    "privkey",
		PeerPublicKey: WarpPeerPublicKey,
		AddressV4:     "172.16.0.2/32",
	}
	awg := AWGParams{
		Jc: 5, Jmin: 20, Jmax: 80, I1: "<b 0x0102>",
		TimingJitter:   true,
		ContentPadding: "10-100",
		RandomTrailers: true,
		DisableCookies: true,
	}

	onConf := BuildConfWithOptions(acct, awg, ProtocolAWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    true,
		IncludeAWG31:   true,
		RangeKeepalive: true,
	})
	if !strings.Contains(onConf, "RandomTrailers = on\n") || !strings.Contains(onConf, "DisableCookies = on\n") {
		t.Fatalf("expected AWG 3.1 `= on` flags in conf:\n%s", onConf)
	}
	if strings.Contains(onConf, "= true") {
		t.Fatalf("awg-tools parse_bool rejects `= true`, must use `= on`:\n%s", onConf)
	}

	offConf := BuildConfWithOptions(acct, awg, ProtocolAWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    true,
		IncludeAWG31:   false,
		RangeKeepalive: true,
	})
	if strings.Contains(offConf, "RandomTrailers") || strings.Contains(offConf, "DisableCookies") {
		t.Fatalf("expected AWG 3.1 flags omitted when IncludeAWG31=false:\n%s", offConf)
	}

	wgConf := BuildConfWithOptions(acct, awg, ProtocolWG, "162.159.192.1:2408", ConfOptions{
		MTU:            DefaultMTU,
		IncludeAWG3:    true,
		IncludeAWG31:   true,
		RangeKeepalive: true,
	})
	if strings.Contains(wgConf, "RandomTrailers") || strings.Contains(wgConf, "DisableCookies") {
		t.Fatalf("ProtocolWG must omit AWG 3.1 flags:\n%s", wgConf)
	}

	s, _, tun, _ := newTestService(t)
	if err := s.d.Store.SetAccount(&Account{
		ID: "acc", PrivateKey: "priv", PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2/32",
	}); err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetAWG(awg); err != nil {
		t.Fatal(err)
	}
	kmod31 := false
	s.d.SupportsKernelAWG31 = func() bool { return kmod31 }
	if s.State().SupportsKernelAWG31 {
		t.Fatal("expected SupportsKernelAWG31=false")
	}
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Mode: TargetKernel, Endpoint: "162.159.192.1:2408", Protocol: ProtocolAWG,
	}); err != nil {
		t.Fatal(err)
	}
	kmod31 = true
	if !s.State().SupportsKernelAWG31 {
		t.Fatal("expected SupportsKernelAWG31=true")
	}
	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "create", Mode: TargetKernel, Endpoint: "162.159.192.2:2408", Protocol: ProtocolAWG,
	}); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(tun.created[0], "RandomTrailers") || strings.Contains(tun.created[0], "DisableCookies") {
		t.Fatalf("kernel <3.1 leaked AWG 3.1 flags:\n%s", tun.created[0])
	}
	if !strings.Contains(tun.created[1], "RandomTrailers = on\n") || !strings.Contains(tun.created[1], "DisableCookies = on\n") {
		t.Fatalf("kernel >=3.1 missing AWG 3.1 flags:\n%s", tun.created[1])
	}
}

func TestServiceSaveConfig_SignatureDomainAndPresetRegenerates(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := s.d.Store.Config()
	cfg.AWG.SignatureProfile = "dns"
	cfg.AWG.SignatureHostPreset = "custom"
	cfg.AWG.SignatureDomain = "bad_single_label"
	if _, err := s.SaveConfig(context.Background(), cfg); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for invalid domain, got %v", err)
	}

	// Домен вне пула ru_whitelist: иначе случайный выбор пресета мог дать его же
	// и для профиля dns тот же I1 (F887).
	cfg.AWG.SignatureDomain = "https://Example.ORG/test"
	saved, err := s.SaveConfig(context.Background(), cfg)
	if err != nil {
		t.Fatalf("SaveConfig valid domain: %v", err)
	}
	if saved.AWG.SignatureDomain != "example.org" || saved.AWG.GeneratedDomain != "example.org" || saved.AWG.I1 == "" {
		t.Fatalf("unexpected saved signature fields: %+v", saved.AWG)
	}

	firstI1 := saved.AWG.I1
	cfg2 := saved
	cfg2.AWG.SignatureHostPreset = "ru_whitelist"
	cfg2.AWG.SignatureDomain = ""
	saved2, err := s.SaveConfig(context.Background(), cfg2)
	if err != nil {
		t.Fatalf("SaveConfig ru_whitelist: %v", err)
	}
	if saved2.AWG.SignatureHostPreset != "ru_whitelist" || saved2.AWG.GeneratedDomain == "" || saved2.AWG.I1 == "" || saved2.AWG.I1 == firstI1 {
		t.Fatalf("expected regenerated I1 for ru_whitelist: %+v", saved2.AWG)
	}
}

func TestAutoRenameDisabled_SkipsWatchdogAndManualRename(t *testing.T) {
	if !DefaultConfig().TunnelAutoRename() {
		t.Fatal("DefaultConfig().TunnelAutoRename() must default to true")
	}
	if !normalizeConfig(Config{}).TunnelAutoRename() {
		t.Fatal("normalizeConfig(Config{}).TunnelAutoRename() must default to true")
	}

	s, r, tun, pr := newTestService(t)
	r.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
	pr.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}

	autoRename := false
	p := testProfile()
	cfg := s.d.Store.Config()
	cfg.AutoRename = &autoRename
	cfg.Profiles = []Profile{p}
	cfg.ActiveProfileID = p.ID
	saved, err := s.SaveConfig(context.Background(), cfg)
	if err != nil {
		t.Fatalf("SaveConfig: %v", err)
	}
	if saved.TunnelAutoRename() {
		t.Fatal("expected saved.TunnelAutoRename() == false")
	}

	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 1 {
		t.Fatalf("expected watchdog swap even with AutoRename=false, swaps=%v", tun.swaps)
	}
	if len(tun.renames) != 0 {
		t.Fatalf("expected no tunnel rename when AutoRename=false, renames=%v", tun.renames)
	}
	if gotRef, _ := tun.Get(context.Background(), TargetNative, "awg10"); gotRef == nil || gotRef.Name != "WARP" {
		t.Fatalf("expected tunnel name preserved as WARP, got %+v", gotRef)
	}
	if gotCfg := s.d.Store.Config(); len(gotCfg.Profiles) != 1 || gotCfg.Profiles[0].Name != "WARP" {
		t.Fatalf("expected profile name preserved as WARP, got %+v", gotCfg.Profiles)
	}

	if _, err := s.Apply(context.Background(), ApplyRequest{
		Action: "swap", Endpoint: "188.114.97.5:4500", Colo: "FRA", Mode: TargetNative, TargetID: "awg10",
	}); err != nil {
		t.Fatalf("Apply swap: %v", err)
	}
	if len(tun.renames) != 0 {
		t.Fatalf("expected manual swap not to rename when AutoRename=false, renames=%v", tun.renames)
	}
}

func TestWatchedTunnels_RespectsModeAndEnabled(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := Config{
		ProfileMode:     ProfileModeSingle,
		ActiveProfileID: "p1",
		Profiles: []Profile{
			{ID: "p1", Name: "WARP One", Enabled: true, TargetMode: TargetKernel, TargetID: "awg1"},
			{ID: "p2", Name: "WARP Two", Enabled: false, TargetMode: TargetSystem, TargetID: "Wireguard0"},
		},
	}
	if err := s.d.Store.SetConfig(normalizeConfig(cfg)); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	s.setWatch(ctx, "p1", func(ws *WatchStatus) { ws.State = WatchOK })

	got := s.WatchedTunnels()
	if len(got) != 1 || got["kernel:awg1"].ProfileName != "WARP One" || got["kernel:awg1"].State != WatchOK {
		t.Fatalf("single mode WatchedTunnels = %+v, want only kernel:awg1", got)
	}

	cfg.ProfileMode = ProfileModeMulti
	cfg.Profiles[1].Enabled = true
	if err := s.d.Store.SetConfig(normalizeConfig(cfg)); err != nil {
		t.Fatal(err)
	}
	s.setWatch(ctx, "p2", func(ws *WatchStatus) { ws.State = WatchDegraded; ws.Message = "timeout" })
	got2 := s.WatchedTunnels()
	if len(got2) != 2 || got2["system:Wireguard0"].State != WatchDegraded || got2["system:Wireguard0"].Message != "timeout" {
		t.Fatalf("multi mode WatchedTunnels = %+v, want both active profiles", got2)
	}
}

func TestRegisterWithOptions_RelayProxyBypassAndAltHost(t *testing.T) {
	ctx := context.Background()

	t.Run("custom relay and invalid relay rejection", func(t *testing.T) {
		relayHits := 0
		relayClient := &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
			if r.URL.Host != "warp-relay.example.com" || r.URL.Path != "/v0a4005/reg" {
				t.Errorf("unexpected relay URL: %s", r.URL.String())
			}
			relayHits++
			rec := httptest.NewRecorder()
			rec.Header().Set("Content-Type", "application/json")
			_, _ = fmt.Fprintf(rec, `{"id":"rel-1","token":"tok-rel","warp_enabled":true,"account":{"account_type":"free"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.9"}}}}`, WarpPeerPublicKey)
			return rec.Result(), nil
		})}

		st, err := NewStore(t.TempDir(), plainCipher{})
		if err != nil {
			t.Fatal(err)
		}
		s := New(Deps{
			Store: st,
			HTTP:  func(string) (*http.Client, error) { return relayClient, nil },
		})
		t.Cleanup(s.Stop)

		for _, bad := range []string{
			"http://relay.example.com",
			"http://127.0.0.1:8080",
			"http://localhost:8080",
			"https://localhost",
			"https://127.0.0.1",
			"https://[::1]",
			"https://192.168.1.1",
			"https://10.0.0.1",
			"https://172.16.0.1",
			"https://100.64.0.1",
		} {
			if _, err := s.RegisterWithOptions(ctx, RegisterOptions{RelayURL: bad}); !errors.Is(err, ErrInvalidInput) {
				t.Fatalf("expected ErrInvalidInput for relay %q, got %v", bad, err)
			}
		}
		acct, err := s.RegisterWithOptions(ctx, RegisterOptions{RelayURL: "https://warp-relay.example.com"})
		if err != nil {
			t.Fatalf("RegisterWithOptions via relay failed: %v", err)
		}
		if relayHits != 1 || acct.ID != "rel-1" || !acct.HasToken || acct.Imported {
			t.Fatalf("unexpected relay account: hits=%d acct=%+v", relayHits, acct)
		}
	})

	t.Run("explicit proxyUrl skips direct WAN and fallbacks", func(t *testing.T) {
		api := newFakeWarpAPI(t)
		st, err := NewStore(t.TempDir(), plainCipher{})
		if err != nil {
			t.Fatal(err)
		}
		var gotProxyURL string
		wanCalled := false
		fbCalled := false
		s := New(Deps{
			Store: st,
			HTTP: func(string) (*http.Client, error) {
				wanCalled = true
				return nil, errors.New("should not dial WAN")
			},
			HTTPFallbacks: func(context.Context) []FallbackClient {
				fbCalled = true
				return nil
			},
			HTTPProxyClient: func(u string) (*http.Client, error) {
				gotProxyURL = u
				return api.srv.Client(), nil
			},
		})
		t.Cleanup(s.Stop)

		acct, err := s.RegisterWithOptions(ctx, RegisterOptions{ProxyURL: "socks5://127.0.0.1:1080"})
		if err != nil {
			t.Fatalf("RegisterWithOptions via proxy failed: %v", err)
		}
		if gotProxyURL != "socks5://127.0.0.1:1080" || wanCalled || fbCalled || acct.ID != "dev-1" {
			t.Fatalf("unexpected proxy behavior: url=%q wan=%v fb=%v acct=%+v", gotProxyURL, wanCalled, fbCalled, acct)
		}
	})

	t.Run("direct TLS bypass recovers before fallbacks", func(t *testing.T) {
		api := newFakeWarpAPI(t)
		st, err := NewStore(t.TempDir(), plainCipher{})
		if err != nil {
			t.Fatal(err)
		}
		fbCalled := false
		s := New(Deps{
			Store: st,
			HTTP: func(string) (*http.Client, error) {
				return &http.Client{Transport: failRoundTripper{err: errors.New("tspu reset")}}, nil
			},
			HTTPDirectBypass: func(string) (*http.Client, error) {
				return api.srv.Client(), nil
			},
			HTTPFallbacks: func(context.Context) []FallbackClient {
				fbCalled = true
				return nil
			},
		})
		t.Cleanup(s.Stop)

		acct, err := s.Register(ctx)
		if err != nil {
			t.Fatalf("Register with bypass failed: %v", err)
		}
		if fbCalled || acct.ID != "dev-1" {
			t.Fatalf("expected bypass recovery without fallbacks, fb=%v acct=%+v", fbCalled, acct)
		}
	})

	t.Run("fallback to alt host when primary fails", func(t *testing.T) {
		primarySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.WriteHeader(http.StatusServiceUnavailable)
		}))
		defer primarySrv.Close()

		altSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/json")
			_, _ = fmt.Fprintf(w, `{"id":"alt-1","token":"tok-alt","warp_enabled":true,"account":{"account_type":"free"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.2"}}}}`, WarpPeerPublicKey)
		}))
		defer altSrv.Close()

		origPrimary, origAlt := cfAPIBase, cfAPIBaseAlt
		cfAPIBase, cfAPIBaseAlt = primarySrv.URL, altSrv.URL
		t.Cleanup(func() {
			cfAPIBase, cfAPIBaseAlt = origPrimary, origAlt
		})

		st, err := NewStore(t.TempDir(), plainCipher{})
		if err != nil {
			t.Fatal(err)
		}
		s := New(Deps{
			Store: st,
			HTTP:  func(string) (*http.Client, error) { return altSrv.Client(), nil },
		})
		t.Cleanup(s.Stop)

		acct, err := s.Register(ctx)
		if err != nil {
			t.Fatalf("expected alt host recovery, got %v", err)
		}
		if acct.ID != "alt-1" {
			t.Fatalf("expected alt-1 account, got %+v", acct)
		}
	})
}

func TestImportAccount_AndTokenlessGuards(t *testing.T) {
	ctx := context.Background()
	priv, _, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}

	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	netCalled := false
	s := New(Deps{
		Store: st,
		HTTP: func(string) (*http.Client, error) {
			netCalled = true
			return nil, errors.New("unexpected network call")
		},
	})
	t.Cleanup(s.Stop)

	conf := fmt.Sprintf("[Interface]\nPrivateKey = %s\nAddress = 172.16.0.5/32\n[Peer]\nPublicKey = %s\n", priv, WarpPeerPublicKey)
	acct, err := s.ImportAccount(ctx, conf)
	if err != nil {
		t.Fatalf("ImportAccount failed: %v", err)
	}
	if !acct.Imported || acct.HasToken || acct.Token != "" || !strings.HasPrefix(acct.ID, "imported-") {
		t.Fatalf("unexpected imported account flags: %+v", acct)
	}

	if _, err := s.SetLicense(ctx, "lic-key"); !errors.Is(err, ErrInvalidInput) || netCalled {
		t.Fatalf("expected SetLicense rejection without network call, err=%v netCalled=%v", err, netCalled)
	}
	if err := s.DeleteAccountLocal(ctx); err != nil || netCalled {
		t.Fatalf("expected local-only delete for tokenless account, err=%v netCalled=%v", err, netCalled)
	}
	if s.d.Store.Account() != nil {
		t.Fatal("expected account cleared after DeleteAccountLocal")
	}

	// С токеном SetLicense продолжает работать через Cloudflare API.
	api := newFakeWarpAPI(t)
	s2 := New(Deps{
		Store: st,
		HTTP:  func(string) (*http.Client, error) { return api.srv.Client(), nil },
	})
	t.Cleanup(s2.Stop)
	jsonWithToken := fmt.Sprintf(`{"id":"tok-acc","token":"secret-tok","private_key":%q,"peer_public_key":%q,"address_v4":"172.16.0.2"}`, priv, WarpPeerPublicKey)
	acct2, err := s2.ImportAccount(ctx, jsonWithToken)
	if err != nil || !acct2.HasToken || !acct2.Imported {
		t.Fatalf("expected tokened import, err=%v acct=%+v", err, acct2)
	}
	if _, err := s2.SetLicense(ctx, "valid-lic"); err != nil {
		t.Fatalf("SetLicense on tokened import failed: %v", err)
	}
}

func TestApply_OfflineReuseAccountAndSecondTunnelGuard(t *testing.T) {
	ctx := context.Background()
	priv, pub, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	tun := &fakeTunnels{refs: map[string]*TunnelRef{}}
	s := New(Deps{
		Store:   st,
		Tunnels: tun,
		HTTP: func(string) (*http.Client, error) {
			return &http.Client{Transport: failRoundTripper{err: errors.New("TLS handshake timeout")}}, nil
		},
	})
	t.Cleanup(s.Stop)

	conf := fmt.Sprintf("[Interface]\nPrivateKey = %s\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = %s\n", priv, WarpPeerPublicKey)
	if _, err := s.ImportAccount(ctx, conf); err != nil {
		t.Fatal(err)
	}

	// 1. В офлайне без ReuseAccount туннель НЕ переходит молча на ключ основного аккаунта.
	if _, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.193.9:2408",
	}); err == nil {
		t.Fatal("expected error in offline Apply without ReuseAccount=true")
	}

	// 1b. Явный ReuseAccount=true создаёт первый туннель на ключе основного аккаунта.
	res1, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.193.9:2408", ReuseAccount: true,
	})
	if err != nil {
		t.Fatalf("explicit ReuseAccount Apply failed: %v", err)
	}
	if !res1.AccountReused || res1.Tunnel == nil {
		t.Fatalf("expected AccountReused=true, got %+v", res1)
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, res1.Tunnel.ID)].LocalPublicKey = pub
	tun.mu.Unlock()

	// 2. Второй туннель на том же ключе отвергается как при явном ReuseAccount, так и в офлайне.
	if _, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.193.10:2408",
	}); err == nil {
		t.Fatal("expected error creating second tunnel on already-used key")
	}
	if _, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.193.10:2408", ReuseAccount: true,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for explicit ReuseAccount on busy key, got %v", err)
	}

	// 3. После удаления первого туннеля сбой Tunnels.Create при повторном использовании
	// основного аккаунта НЕ вызывает dropRegistration у Cloudflare.
	tun.mu.Lock()
	delete(tun.refs, key(TargetNative, res1.Tunnel.ID))
	tun.mu.Unlock()
	if _, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.193.11:2408", ReuseAccount: true,
	}); err != nil {
		t.Fatalf("ReuseAccount after first tunnel removed failed: %v", err)
	}
	tun.mu.Lock()
	for id, ref := range tun.refs {
		delete(tun.refs, id)
		_ = ref
	}
	tun.createErr = errors.New("ndms fail")
	tun.mu.Unlock()

	api := newFakeWarpAPI(t)
	sOnline := New(Deps{
		Store:   st,
		Tunnels: tun,
		HTTP:    func(string) (*http.Client, error) { return api.srv.Client(), nil },
	})
	t.Cleanup(sOnline.Stop)
	if err := st.SetAccount(&Account{ID: "keep-primary", Token: "tok-keep", PrivateKey: priv, PublicKey: pub, PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", HasToken: true}); err != nil {
		t.Fatal(err)
	}
	if _, err := sOnline.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Endpoint: "162.159.193.12:2408", ReuseAccount: true,
	}); err == nil {
		t.Fatal("expected createErr failure")
	}
	time.Sleep(30 * time.Millisecond)
	api.mu.Lock()
	deleted := append([]string(nil), api.deleted...)
	api.mu.Unlock()
	if len(deleted) != 0 {
		t.Fatalf("reused primary account must not be dropped on Create failure, deleted=%v", deleted)
	}
}

func TestDoAccountOpWithBase_ClosesAllFallbacks(t *testing.T) {
	ctx := context.Background()
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}

	makeService := func(closed *[3]bool) *Service {
		s := New(Deps{
			Store: st,
			HTTP: func(string) (*http.Client, error) {
				return &http.Client{Transport: failRoundTripper{err: errors.New("wan blocked")}}, nil
			},
			HTTPFallbacks: func(context.Context) []FallbackClient {
				return []FallbackClient{
					{Client: &http.Client{Transport: failRoundTripper{err: errors.New("fb0")}}, Close: func() { closed[0] = true }},
					{Client: &http.Client{Transport: failRoundTripper{err: errors.New("fb1")}}, Close: func() { closed[1] = true }},
					{Client: &http.Client{Transport: failRoundTripper{err: errors.New("fb2")}}, Close: func() { closed[2] = true }},
				}
			},
		})
		t.Cleanup(s.Stop)
		return s
	}

	// 1. Early success on fb0 still closes fb1 and fb2.
	var closedEarly [3]bool
	sEarly := makeService(&closedEarly)
	if err := sEarly.doAccountOpWithBase(ctx, RegisterOptions{}, func(hc *http.Client, _ string) error {
		if closedEarly[0] {
			return errors.New("closed before callback")
		}
		// Succeed when using fb0 (non-WAN client).
		if hc.Transport != nil {
			if _, ok := hc.Transport.(failRoundTripper); ok {
				if err := hc.Transport.(failRoundTripper).err; err.Error() == "fb0" {
					return nil
				}
			}
		}
		return errors.New("wan blocked")
	}); err != nil {
		t.Fatalf("early fallback success failed: %v", err)
	}
	if closedEarly != [3]bool{true, true, true} {
		t.Fatalf("expected all fallbacks closed on early success, got %v", closedEarly)
	}

	// 2. All fail closes all fallbacks.
	var closedAllFail [3]bool
	sFail := makeService(&closedAllFail)
	if err := sFail.doAccountOpWithBase(ctx, RegisterOptions{}, func(_ *http.Client, _ string) error {
		return errors.New("network timeout")
	}); err == nil {
		t.Fatal("expected failure when all fallbacks fail")
	}
	if closedAllFail != [3]bool{true, true, true} {
		t.Fatalf("expected all fallbacks closed on failure, got %v", closedAllFail)
	}

	// 3. Cancelled context still closes pre-created fallbacks.
	var closedCancel [3]bool
	sCancel := makeService(&closedCancel)
	cctx, cancel := context.WithCancel(ctx)
	cancel()
	_ = sCancel.doAccountOpWithBase(cctx, RegisterOptions{}, func(_ *http.Client, _ string) error {
		return errors.New("cancelled")
	})
	if closedCancel != [3]bool{true, true, true} {
		t.Fatalf("expected all fallbacks closed on canceled context, got %v", closedCancel)
	}
}

func TestRegisterWithOptions_CustomRelayDoesNotSendExistingToken(t *testing.T) {
	ctx := context.Background()
	priv, pub, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if err := st.SetAccount(&Account{
		ID:            "existing-plus-id",
		Token:         "sensitive-existing-token",
		PrivateKey:    priv,
		PublicKey:     pub,
		PeerPublicKey: WarpPeerPublicKey,
		AddressV4:     "172.16.0.2",
		WarpPlus:      true,
		HasToken:      true,
	}); err != nil {
		t.Fatal(err)
	}

	var gotMethod, gotAuth, gotPath string
	relayClient := &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
		gotMethod = r.Method
		gotAuth = r.Header.Get("Authorization")
		gotPath = r.URL.Path
		rec := httptest.NewRecorder()
		rec.Header().Set("Content-Type", "application/json")
		_, _ = fmt.Fprintf(rec, `{"id":"rel-new","token":"tok-rel-new","warp_enabled":true,"account":{"account_type":"free"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.8"}}}}`, WarpPeerPublicKey)
		return rec.Result(), nil
	})}

	s := New(Deps{
		Store: st,
		HTTP:  func(string) (*http.Client, error) { return relayClient, nil },
	})
	t.Cleanup(s.Stop)

	acct, err := s.RegisterWithOptions(ctx, RegisterOptions{RelayURL: "https://warp-relay.example.com"})
	if err != nil {
		t.Fatalf("RegisterWithOptions via relay failed: %v", err)
	}
	if gotMethod != http.MethodPost || gotPath != "/v0a4005/reg" || gotAuth != "" {
		t.Fatalf("custom relay must register cleanly without sending existing token: method=%s path=%s auth=%q", gotMethod, gotPath, gotAuth)
	}
	if acct.ID != "rel-new" {
		t.Fatalf("expected new relay account rel-new, got %+v", acct)
	}
}

func TestApiDo_RejectsRedirectsAndDisallowedRelayIPs(t *testing.T) {
	ctx := context.Background()
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}

	targetHits := 0
	redirectTarget := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		targetHits++
		w.WriteHeader(http.StatusOK)
	}))
	defer redirectTarget.Close()

	redirSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, redirectTarget.URL, http.StatusFound)
	}))
	defer redirSrv.Close()

	err = apiDo(ctx, redirSrv.Client(), http.MethodPost, redirSrv.URL+"/reg", "tok-1", map[string]string{"key": "abc"}, nil)
	var se *apiStatusError
	if !errors.As(err, &se) || se.Code != http.StatusFound || targetHits != 0 {
		t.Fatalf("expected non-followed 302 redirect error with 0 target hits, got err=%v targetHits=%d", err, targetHits)
	}
	if shouldRetryFallback(err) {
		t.Fatal("302 redirect status should not retry fallbacks")
	}

	for _, badRelay := range []string{
		"http://relay.example.com",
		"http://127.0.0.1:8080",
		"http://localhost:8080",
		"https://localhost",
		"https://sub.localhost",
		"https://127.0.0.1",
		"https://[::1]",
		"https://192.168.1.1",
		"https://10.0.0.1",
		"https://172.16.0.1",
		"https://100.64.0.1",
		"https://169.254.169.254",
		"https://[fe80::1]:8443",
		"https://0.0.0.0",
		"https://[::ffff:169.254.169.254]",
	} {
		if _, nErr := NormalizeRelayBaseURL(badRelay); !errors.Is(nErr, ErrInvalidInput) {
			t.Fatalf("NormalizeRelayBaseURL(%q) = %v, want ErrInvalidInput", badRelay, nErr)
		}
	}

	fbCalled := false
	s := New(Deps{
		Store: st,
		HTTPFallbacks: func(context.Context) []FallbackClient {
			fbCalled = true
			return nil
		},
		HTTPProxyClient: func(string) (*http.Client, error) {
			return &http.Client{
				Transport: failRoundTripper{err: errors.New(`dial socks5://alice:supersecret@127.0.0.1:1: connection refused`)},
			}, nil
		},
	})
	t.Cleanup(s.Stop)

	_, regErr := s.RegisterWithOptions(ctx, RegisterOptions{ProxyURL: "socks5://alice:supersecret@127.0.0.1:1"})
	if regErr == nil || fbCalled {
		t.Fatalf("expected proxy error without fallback, err=%v fbCalled=%v", regErr, fbCalled)
	}
	if strings.Contains(regErr.Error(), "supersecret") {
		t.Fatalf("proxy password leaked in RegisterWithOptions error: %v", regErr)
	}
}

func TestAltAPIBaseFor_IndependentFromPrimaryOverride(t *testing.T) {
	origBase, origAlt := cfAPIBase, cfAPIBaseAlt
	t.Cleanup(func() {
		cfAPIBase, cfAPIBaseAlt = origBase, origAlt
	})

	cfAPIBase = "https://primary.test/v0a4005"
	cfAPIBaseAlt = "https://alt.test/v0a4005"
	if got := altAPIBaseFor(cfAPIBase, RegisterOptions{}); got != "https://alt.test/v0a4005" {
		t.Fatalf("expected alt base returned regardless of cfAPIBase override, got %q", got)
	}
	if got := altAPIBaseFor("https://alt.test/v0a4005", RegisterOptions{}); got != "" {
		t.Fatalf("expected empty alt base when primary == alt, got %q", got)
	}
	if got := altAPIBaseFor(cfAPIBase, RegisterOptions{RelayURL: "https://relay.example.com"}); got != "" {
		t.Fatalf("expected empty alt base for custom RelayURL, got %q", got)
	}
	cfAPIBaseAlt = ""
	if got := altAPIBaseFor(cfAPIBase, RegisterOptions{}); got != "" {
		t.Fatalf("expected empty alt base when cleared, got %q", got)
	}
}

func TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog(t *testing.T) {
	ctx := context.Background()
	s, runner, tun, prober := newTestService(t)
	api := apiOf(t)

	priv1, pub1, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetAccount(&Account{
		ID: "prim-1", Token: "tok-1", PrivateKey: priv1, PublicKey: pub1,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", HasToken: true,
	}); err != nil {
		t.Fatal(err)
	}

	// Create tunnel explicitly reusing primary key.
	res, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Name: "WARP Live", Endpoint: "162.159.193.1:2408", ReuseAccount: true,
	})
	if err != nil || !res.AccountReused || res.Tunnel == nil {
		t.Fatalf("Apply ReuseAccount failed: res=%+v err=%v", res, err)
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, res.Tunnel.ID)].LocalPublicKey = pub1
	tun.refs[key(TargetNative, res.Tunnel.ID)].Running = true
	tun.mu.Unlock()

	tun.ResetListCount()
	tun.ResetListKeysCount()
	if st := s.State(); st.AccountKeyInUseBy != "WARP Live" {
		t.Fatalf("expected State().AccountKeyInUseBy == 'WARP Live', got %q", st.AccountKeyInUseBy)
	}
	if tun.ListKeysCount() != 1 || tun.ListCount() != 0 {
		t.Fatalf("expected State() to use lightweight ListKeys once without full List, got ListKeys=%d List=%d", tun.ListKeysCount(), tun.ListCount())
	}
	tun.ResetListCount()
	tun.ResetListKeysCount()
	if _, err := s.RegisterWithOptions(ctx, RegisterOptions{}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected Register blocked with ErrInvalidInput while key in use, got %v", err)
	}
	if tun.ListKeysCount() != 1 || tun.ListCount() != 0 {
		t.Fatalf("expected RegisterWithOptions to inspect keys once via ListKeys without full List, got ListKeys=%d List=%d", tun.ListKeysCount(), tun.ListCount())
	}
	tun.ResetListCount()
	tun.ResetListKeysCount()
	if err := s.DeleteAccountLocal(ctx); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected DeleteAccountLocal blocked with ErrInvalidInput while key in use, got %v", err)
	}
	if tun.ListKeysCount() != 1 || tun.ListCount() != 0 {
		t.Fatalf("expected DeleteAccountLocal to inspect keys once via ListKeys without full List, got ListKeys=%d List=%d", tun.ListKeysCount(), tun.ListCount())
	}
	if s.d.Store.Account() == nil || len(api.deleted) != 0 {
		t.Fatalf("account or Cloudflare registration must remain intact when delete is blocked: acct=%v deleted=%v", s.d.Store.Account(), api.deleted)
	}

	// Основной ключ у двух туннелей, а завести отдельный слот нечем: скан и find-junk
	// отказывают синхронно, не запуская runner.
	origHTTP := s.d.HTTP
	s.d.HTTP = nil
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg-second")] = &TunnelRef{
		Mode: TargetNative, ID: "awg-second", Name: "WARP Second", LocalPublicKey: pub1, IsWarp: true, Running: true,
	}
	tun.mu.Unlock()
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected offline WAN StartScan blocked with ErrInvalidInput while key shared, got %v", err)
	}
	if err := s.StartFindJunk(FindJunkRequest{I1Profile: "quic"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected offline WAN StartFindJunk blocked with ErrInvalidInput while key shared, got %v", err)
	}
	tun.mu.Lock()
	delete(tun.refs, key(TargetNative, "awg-second"))
	tun.mu.Unlock()
	s.d.HTTP = origHTTP

	// Importing the exact same live tunnel key is rejected (1 ListKeys read total, 0 full List).
	sameConf := fmt.Sprintf("[Interface]\nPrivateKey = %s\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = %s\n", priv1, WarpPeerPublicKey)
	tun.ResetListCount()
	tun.ResetListKeysCount()
	if _, err := s.ImportAccount(ctx, sameConf); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ImportAccount of live tunnel's own key rejected with ErrInvalidInput, got %v", err)
	}
	if tun.ListKeysCount() != 1 || tun.ListCount() != 0 {
		t.Fatalf("expected ImportAccount to inspect keys once via ListKeys without full List, got ListKeys=%d List=%d", tun.ListKeysCount(), tun.ListCount())
	}

	// Собственный ключ целевого туннеля автоподмене не мешает (1 ListKeys read).
	prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	p := Profile{
		ID: "p-live", Name: "WARP Live", Enabled: true, TargetMode: TargetNative, TargetID: res.Tunnel.ID,
		Filters: DefaultFilters(), FailThreshold: 1, CooldownSec: 10,
	}
	if _, err := s.SaveConfig(ctx, Config{ProfileMode: ProfileModeSingle, ActiveProfileID: p.ID, Profiles: []Profile{p}, AWG: s.d.Store.Config().AWG}); err != nil {
		t.Fatal(err)
	}
	tun.ResetListCount()
	tun.ResetListKeysCount()
	s.checkOnce(ctx, p, &watcherState{})
	if got := tun.ListKeysCount(); got != 1 {
		t.Fatalf("expected watchdog swap to inspect key inventory once via ListKeys, got %d", got)
	}
	runner.mu.Lock()
	scanCount := len(runner.calls)
	runner.mu.Unlock()
	if scanCount != 1 || runner.calls[0].PrivateKey != priv1 {
		t.Fatalf("watchdog must scan for the target with its own key, runner calls=%d", scanCount)
	}

	// Когда HTTP доступен и второй слот свободен (ещё не создан), StartScan лениво
	// регистрирует InnerAccount и сканирует его ключом, не трогая ключ живого туннеля.
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
		t.Fatalf("expected WAN StartScan with HTTP available to lazily register secondary slot, got %v", err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if !s.ScanSnapshot().Running && s.ScanSnapshot().Done > 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if inner := s.d.Store.InnerAccount(); inner == nil || inner.PublicKey == pub1 {
		t.Fatalf("expected distinct InnerAccount created for scanner, got %+v", inner)
	}
	runner.mu.Lock()
	if len(runner.calls) != 2 || runner.calls[1].PrivateKey == priv1 {
		t.Fatalf("scanner must use lazy InnerAccount key rather than tunnel's priv1: %+v", runner.calls)
	}
	runner.mu.Unlock()

	// Если второй слот уже есть и тоже занят, а основной ключ у двух туннелей, скан не
	// перезаписывает InnerAccount и отказывает синхронно.
	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg-inner-busy")] = &TunnelRef{
		Mode: TargetNative, ID: "awg-inner-busy", Name: "WARP Inner Busy",
		LocalPublicKey: s.d.Store.InnerAccount().PublicKey, IsWarp: true, Running: true,
	}
	tun.refs[key(TargetNative, "awg-second")] = &TunnelRef{
		Mode: TargetNative, ID: "awg-second", Name: "WARP Second", LocalPublicKey: pub1, IsWarp: true, Running: true,
	}
	tun.mu.Unlock()
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected StartScan blocked when both primary and inner slots are in use, got %v", err)
	}
	tun.mu.Lock()
	delete(tun.refs, key(TargetNative, "awg-inner-busy"))
	delete(tun.refs, key(TargetNative, "awg-second"))
	tun.mu.Unlock()

	// Importing a DIFFERENT spare key succeeds, keeps live tunnel's old registration intact at Cloudflare, and unblocks StartScan!
	priv2, _, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	otherConf := fmt.Sprintf("[Interface]\nPrivateKey = %s\nAddress = 172.16.0.9/32\n[Peer]\nPublicKey = %s\n", priv2, WarpPeerPublicKey)
	imp, err := s.ImportAccount(ctx, otherConf)
	if err != nil || imp == nil || imp.PublicKey == pub1 {
		t.Fatalf("importing distinct spare account failed: imp=%+v err=%v", imp, err)
	}
	time.Sleep(30 * time.Millisecond)
	if _, deleted := api.counts(); len(deleted) != 0 {
		t.Fatalf("old primary registration still in use by live tunnel must NOT be deleted on import: %v", deleted)
	}
	if st := s.State(); st.AccountKeyInUseBy != "" {
		t.Fatalf("expected AccountKeyInUseBy cleared after importing distinct key, got %q", st.AccountKeyInUseBy)
	}
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
		t.Fatalf("expected StartScan unblocked with spare account, got %v", err)
	}
	s.StopScan()
}

func TestImportAccount_DropsUnusedReplacedRegistration(t *testing.T) {
	ctx := context.Background()
	s, _, _, _ := newTestService(t)
	api := apiOf(t)

	priv1, pub1, _ := GenerateKeyPair()
	priv2, _, _ := GenerateKeyPair()
	if err := s.d.Store.SetAccount(&Account{
		ID: "old-unused-id", Token: "tok-unused", PrivateKey: priv1, PublicKey: pub1,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", HasToken: true,
	}); err != nil {
		t.Fatal(err)
	}

	otherConf := fmt.Sprintf("[Interface]\nPrivateKey = %s\nAddress = 172.16.0.5/32\n[Peer]\nPublicKey = %s\n", priv2, WarpPeerPublicKey)
	if _, err := s.ImportAccount(ctx, otherConf); err != nil {
		t.Fatalf("ImportAccount failed: %v", err)
	}
	deleted := api.waitDeleted(t, 1)
	if len(deleted) != 1 || deleted[0] != "old-unused-id" {
		t.Fatalf("expected old unused account dropped via Cloudflare DELETE, got %v", deleted)
	}
}

func TestWatchdog_SwapSkipsWhenPrimaryKeyUsedByUnrecordedSiblingTunnel(t *testing.T) {
	ctx := context.Background()
	s, runner, tun, prober := newTestService(t)

	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg10")].LocalPublicKey = "pub-target"
	// Соседний туннель настроен вне WarpScout (записи в Store.TunnelAccounts нет),
	// но его живой LocalPublicKey совпадает с основным аккаунтом ("pub").
	tun.refs[key(TargetNative, "awg11")] = &TunnelRef{
		Mode: TargetNative, ID: "awg11", Name: "WARP External",
		Iface: "nwg5", Endpoint: "162.159.193.7:2408",
		IsWarp: true, Running: true, LocalPublicKey: "pub",
	}
	tun.mu.Unlock()

	runner.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
	prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	p := testProfile()
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	cfg.ActiveProfileID = p.ID
	cfg.ScanInterface = ""
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}

	s.checkOnce(ctx, p, &watcherState{})
	if len(runner.calls) != 0 || len(tun.swaps) != 0 {
		t.Fatalf("watchdog must not handshake with sibling tunnel's LocalPublicKey on WAN: calls=%d swaps=%d", len(runner.calls), len(tun.swaps))
	}
	if ws := s.State().Watch; len(ws) != 1 || !strings.Contains(ws[0].Message, "WARP External") {
		t.Fatalf("expected watch error naming sibling tunnel WARP External, got %+v", ws)
	}

	// Когда появляется свободный второй слот, автоподмена переходит на него и срабатывает штатно.
	privInner, pubInner, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetInnerAccount(&Account{
		ID: "in-spare", Token: "tok-in", PrivateKey: privInner, PublicKey: pubInner,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.6",
	}); err != nil {
		t.Fatal(err)
	}
	prober.mu.Lock()
	prober.queue = []TraceResult{
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "DME", Loc: "RU", Warp: "on"},
		{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 40},
	}
	prober.mu.Unlock()

	s.checkOnce(ctx, p, &watcherState{})
	if len(runner.calls) != 1 || len(tun.swaps) != 1 {
		t.Fatalf("expected scan & swap using spare InnerAccount: calls=%d swaps=%d", len(runner.calls), len(tun.swaps))
	}
	if runner.calls[0].PrivateKey != privInner || runner.calls[0].Ifname != "eth3" {
		t.Fatalf("expected WAN scan using InnerAccount private key, got ifname=%q priv=%q", runner.calls[0].Ifname, runner.calls[0].PrivateKey)
	}
}

func TestAccountKeyGuard_FailsClosedOnTunnelListError(t *testing.T) {
	ctx := context.Background()
	s, runner, tun, prober := newTestService(t)
	api := apiOf(t)

	priv1, pub1, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	if err := s.d.Store.SetAccount(&Account{
		ID: "prim-1", Token: "tok-1", PrivateKey: priv1, PublicKey: pub1,
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", HasToken: true,
	}); err != nil {
		t.Fatal(err)
	}

	listErr := errors.New("rci unavailable")
	tun.mu.Lock()
	tun.listErr = listErr
	tun.mu.Unlock()

	if st := s.State(); !strings.Contains(st.AccountKeyCheckError, "rci unavailable") || st.AccountKeyInUseBy != "" {
		t.Fatalf("expected State().AccountKeyCheckError containing 'rci unavailable', got %+v", st)
	}
	if _, err := s.RegisterWithOptions(ctx, RegisterOptions{}); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("RegisterWithOptions must fail closed on Tunnels.List error, got %v", err)
	}
	if err := s.DeleteAccountLocal(ctx); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("DeleteAccountLocal must fail closed on Tunnels.List error, got %v", err)
	}
	if s.d.Store.Account() == nil || len(api.deleted) != 0 {
		t.Fatalf("account or Cloudflare state mutated despite inventory error: acct=%v deleted=%v", s.d.Store.Account(), api.deleted)
	}

	priv2, _, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	otherConf := fmt.Sprintf("[Interface]\nPrivateKey = %s\nAddress = 172.16.0.9/32\n[Peer]\nPublicKey = %s\n", priv2, WarpPeerPublicKey)
	if _, err := s.ImportAccount(ctx, otherConf); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("ImportAccount must fail closed on Tunnels.List error, got %v", err)
	}
	if _, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Mode: TargetNative, Name: "WARP Live", Endpoint: "162.159.193.1:2408", ReuseAccount: true,
	}); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("Apply(ReuseAccount) must fail closed on Tunnels.List error, got %v", err)
	}
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("StartScan must fail closed on Tunnels.List error, got %v", err)
	}
	if err := s.StartFindJunk(FindJunkRequest{I1Profile: "quic"}); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("StartFindJunk must fail closed on Tunnels.List error, got %v", err)
	}
	if _, err := s.ensureDistinctAccount(ctx, "nwg3", "other-pub"); err == nil || !strings.Contains(err.Error(), "rci unavailable") {
		t.Fatalf("ensureDistinctAccount must fail closed on Tunnels.List error, got %v", err)
	}

	prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
	p := testProfile()
	if _, err := s.SaveConfig(ctx, Config{ProfileMode: ProfileModeSingle, ActiveProfileID: p.ID, Profiles: []Profile{p}, AWG: s.d.Store.Config().AWG}); err != nil {
		t.Fatal(err)
	}
	s.checkOnce(ctx, p, &watcherState{})
	if len(runner.calls) != 0 {
		t.Fatalf("watchdog must not scan when tunnel inventory failed, calls=%d", len(runner.calls))
	}
	if ws := s.State().Watch; len(ws) != 1 || !strings.Contains(ws[0].Message, "rci unavailable") {
		t.Fatalf("expected watch error reporting Tunnels.List failure, got %+v", ws)
	}

	// Первичная регистрация при отсутствии аккаунта остаётся доступной даже при сбое Tunnels.List.
	if err := s.d.Store.SetAccount(nil); err != nil {
		t.Fatal(err)
	}
	fresh, err := s.RegisterWithOptions(ctx, RegisterOptions{})
	if err != nil || fresh == nil {
		t.Fatalf("initial registration with nil account must succeed even when Tunnels.List errors: fresh=%+v err=%v", fresh, err)
	}
}

func TestApply_ReuseAccount_SerializedWithReissueAndConcurrentApply(t *testing.T) {
	ctx := context.Background()
	priv, pub, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}

	t.Run("concurrent_apply_reuse_allows_only_one", func(t *testing.T) {
		s, _, tun, _ := newTestService(t)
		if err := s.d.Store.SetAccount(&Account{
			ID: "prim-race-1", Token: "tok-1", PrivateKey: priv, PublicKey: pub,
			PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", HasToken: true,
		}); err != nil {
			t.Fatal(err)
		}

		entered := make(chan struct{}, 2)
		proceed := make(chan struct{})
		tun.beforeCreate = func() {
			entered <- struct{}{}
			<-proceed
		}
		tun.onCreate = func(r *TunnelRef) { r.LocalPublicKey, r.Running = pub, true }

		var wg sync.WaitGroup
		wg.Add(2)
		var resA, resB *ApplyResult
		var errA, errB error
		go func() {
			defer wg.Done()
			resA, errA = s.Apply(ctx, ApplyRequest{
				Action: "create", Mode: TargetNative, Name: "WARP A", Endpoint: "162.159.193.1:2408", ReuseAccount: true,
			})
		}()
		<-entered
		go func() {
			defer wg.Done()
			resB, errB = s.Apply(ctx, ApplyRequest{
				Action: "create", Mode: TargetNative, Name: "WARP B", Endpoint: "162.159.193.2:2408", ReuseAccount: true,
			})
		}()
		// Первый Apply прошёл проверку ключа и ещё не создал туннель: второй обязан
		// ждать замка, а не пройти ту же проверку.
		select {
		case <-entered:
			t.Error("второй Apply дошёл до создания туннеля, пока первый не завершён")
		case <-time.After(100 * time.Millisecond):
		}
		close(proceed)
		wg.Wait()

		if (errA == nil) == (errB == nil) {
			t.Fatalf("expected exactly 1 Apply(ReuseAccount) to succeed and 1 to fail: errA=%v resA=%+v errB=%v resB=%+v", errA, resA, errB, resB)
		}
		failErr := errA
		if failErr == nil {
			failErr = errB
		}
		if !errors.Is(failErr, ErrInvalidInput) {
			t.Fatalf("expected losing concurrent Apply(ReuseAccount) to fail with ErrInvalidInput, got %v", failErr)
		}
	})

	t.Run("reissue_waits_for_apply_reuse_and_fails", func(t *testing.T) {
		s, _, tun, _ := newTestService(t)
		api := apiOf(t)
		if err := s.d.Store.SetAccount(&Account{
			ID: "prim-race-2", Token: "tok-2", PrivateKey: priv, PublicKey: pub,
			PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", HasToken: true,
		}); err != nil {
			t.Fatal(err)
		}

		entered := make(chan struct{})
		proceed := make(chan struct{})
		tun.beforeCreate = func() {
			close(entered)
			<-proceed
		}
		tun.onCreate = func(r *TunnelRef) { r.LocalPublicKey, r.Running = pub, true }

		applyCh, regCh := make(chan error, 1), make(chan error, 1)
		go func() {
			_, err := s.Apply(ctx, ApplyRequest{
				Action: "create", Mode: TargetNative, Name: "WARP Race", Endpoint: "162.159.193.1:2408", ReuseAccount: true,
			})
			applyCh <- err
		}()
		<-entered
		go func() {
			_, err := s.RegisterWithOptions(ctx, RegisterOptions{})
			regCh <- err
		}()
		select {
		case err := <-regCh:
			t.Fatalf("перевыпуск не дождался создания туннеля на этом же ключе: %v", err)
		case <-time.After(100 * time.Millisecond):
		}
		close(proceed)
		applyErr, regErr := <-applyCh, <-regCh

		if applyErr != nil {
			t.Fatalf("expected Apply(ReuseAccount) to succeed, got %v", applyErr)
		}
		if !errors.Is(regErr, ErrInvalidInput) {
			t.Fatalf("expected concurrent RegisterWithOptions to block/fail with ErrInvalidInput after Apply recorded tunnel, got %v", regErr)
		}
		if got := s.d.Store.Account(); got == nil || got.PublicKey != pub {
			t.Fatalf("primary account key changed unexpectedly during serialized Apply+Reissue: %+v", got)
		}
		if reg, deleted := api.counts(); reg != 0 || len(deleted) != 0 {
			t.Fatalf("Cloudflare API must not rotate or delete primary account while serialized Apply acquired it: reg=%d deleted=%v", reg, deleted)
		}
	})
}

// ── ключ одного туннеля, relay и закрепление ключа за сканом ─────

// legacyKeyService — раскладка до записи на каждый туннель: awg10 работает на
// ключе основной учётной записи, записи в TunnelAccounts у него нет.
func legacyKeyService(t *testing.T) (*Service, *fakeRunner, *fakeTunnels, *fakeProber, *captureLog) {
	t.Helper()
	s, runner, tun, prober := newTestService(t)
	log := &captureLog{}
	s.d.Log = log
	tun.refs[key(TargetNative, "awg10")].LocalPublicKey = "pub"
	return s, runner, tun, prober, log
}

func runScan(t *testing.T, s *Service, req ScanRequest) (ScanStatus, error) {
	t.Helper()
	req.Filters.Protocol = ProtocolWG
	if err := s.StartScan(req); err != nil {
		return ScanStatus{}, err
	}
	s.wg.Wait()
	return s.ScanSnapshot(), nil
}

func (l *captureLog) has(sub string) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	return slices.ContainsFunc(l.msgs, func(m string) bool { return strings.Contains(m, sub) })
}

func TestWatchdog_SwapScansWithTargetsOwnPrimaryKey(t *testing.T) {
	prep := func(t *testing.T) (*Service, *fakeRunner, *fakeTunnels, Profile) {
		s, runner, tun, prober, _ := legacyKeyService(t)
		runner.hits = []Hit{{Endpoint: "188.114.96.9:2408", PingMs: 40, Colo: "HEL", Loc: "FI"}}
		prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
		p := testProfile()
		cfg := s.d.Store.Config()
		cfg.Profiles, cfg.ActiveProfileID, cfg.ScanInterface = []Profile{p}, p.ID, "nwg1"
		if err := s.d.Store.SetConfig(cfg); err != nil {
			t.Fatal(err)
		}
		return s, runner, tun, p
	}

	t.Run("свой ключ через WAN", func(t *testing.T) {
		s, runner, tun, p := prep(t)
		s.checkOnce(context.Background(), p, &watcherState{})
		if len(runner.calls) != 1 || runner.calls[0].Ifname != "eth3" || runner.calls[0].PrivateKey != "cHJpdg==" || len(tun.swaps) != 1 {
			t.Fatalf("туннель на ключе основной записи остался без автоподмены: %+v swaps=%v", runner.calls, tun.swaps)
		}
	})
	t.Run("через сам себя нельзя", func(t *testing.T) {
		s, runner, tun, p := prep(t)
		// WAN неизвестен — маршрут скана остаётся самим целевым туннелем.
		s.d.WAN = func(context.Context) (string, bool) { return "", true }
		s.checkOnce(context.Background(), p, &watcherState{})
		if len(runner.calls) != 0 || len(tun.swaps) != 0 {
			t.Fatalf("скан через туннель его же ключом: %+v", runner.calls)
		}
	})
}

func TestManualScan_FallsBackToKeyOfSingleTunnel(t *testing.T) {
	const warning = "скан идёт ключом туннеля \"WARP\""
	failHTTP := func(string) (*http.Client, error) {
		return &http.Client{Transport: failRoundTripper{err: errors.New("API недоступен")}}, nil
	}

	t.Run("регистрация слота не удалась", func(t *testing.T) {
		s, runner, _, _, log := legacyKeyService(t)
		s.d.HTTP = failHTTP
		st, err := runScan(t, s, ScanRequest{})
		if err != nil || st.Error != "" || len(runner.calls) != 1 || runner.calls[0].PrivateKey != "cHJpdg==" {
			t.Fatalf("скан не откатился на основной ключ: err=%v st=%+v calls=%+v", err, st, runner.calls)
		}
		if !log.has(warning) {
			t.Fatalf("нет предупреждения в журнале: %v", log.msgs)
		}
	})
	t.Run("нет транспорта, find-junk", func(t *testing.T) {
		s, runner, _, _, log := legacyKeyService(t)
		s.d.HTTP = nil
		if err := s.StartFindJunk(FindJunkRequest{I1Profile: "quic", MaxAttempts: 1, PerSubnet: 1}); err != nil {
			t.Fatal(err)
		}
		s.wg.Wait()
		if len(runner.calls) != 1 || runner.calls[0].PrivateKey != "cHJpdg==" || !log.has(warning) {
			t.Fatalf("подбор не откатился на основной ключ: %+v log=%v", runner.calls, log.msgs)
		}
	})
	t.Run("второй слот тоже занят", func(t *testing.T) {
		s, runner, tun, _, log := legacyKeyService(t)
		if err := s.d.Store.SetInnerAccount(&Account{ID: "in", Token: "t", PrivateKey: "aW5uZXI=", PublicKey: "pub-inner"}); err != nil {
			t.Fatal(err)
		}
		tun.refs[key(TargetNative, "awg20")] = &TunnelRef{Mode: TargetNative, ID: "awg20", Name: "Каскад", IsWarp: true, LocalPublicKey: "pub-inner"}
		if _, err := runScan(t, s, ScanRequest{}); err != nil || len(runner.calls) != 1 || runner.calls[0].PrivateKey != "cHJpdg==" || !log.has(warning) {
			t.Fatalf("err=%v calls=%+v log=%v", err, runner.calls, log.msgs)
		}
	})
	t.Run("регистрация удалась — туннель не трогаем", func(t *testing.T) {
		s, runner, _, _, log := legacyKeyService(t)
		if _, err := runScan(t, s, ScanRequest{}); err != nil || len(runner.calls) != 1 || runner.calls[0].PrivateKey == "cHJpdg==" || log.has("кратко прервёт") {
			t.Fatalf("err=%v calls=%+v log=%v", err, runner.calls, log.msgs)
		}
	})
	t.Run("два владельца — отказ", func(t *testing.T) {
		s, runner, tun, _, _ := legacyKeyService(t)
		s.d.HTTP = failHTTP
		tun.refs[key(TargetNative, "awg11")] = &TunnelRef{Mode: TargetNative, ID: "awg11", Name: "Второй", IsWarp: true, LocalPublicKey: "pub"}
		st, err := runScan(t, s, ScanRequest{})
		if err != nil || !strings.Contains(st.Error, "Второй") || len(runner.calls) != 0 {
			t.Fatalf("ключ двух туннелей пошёл в скан: err=%v st=%+v calls=%+v", err, st, runner.calls)
		}
	})
	t.Run("владелец — чужой защищённый туннель — отказ", func(t *testing.T) {
		s, runner, tun, _, _ := legacyKeyService(t)
		s.d.HTTP = failHTTP
		tun.refs[key(TargetNative, "awg10")].Protected = true
		if st, err := runScan(t, s, ScanRequest{}); err != nil || st.Error == "" || len(runner.calls) != 0 {
			t.Fatalf("скан прервал защищённый туннель: err=%v st=%+v calls=%+v", err, st, runner.calls)
		}
	})
	t.Run("запись TunnelAccounts и живой ключ — один владелец", func(t *testing.T) {
		s, runner, _, _, _ := legacyKeyService(t)
		s.d.HTTP = failHTTP
		if err := s.d.Store.AddTunnelAccount(TunnelAccount{Account: *s.d.Store.Account(), TunnelMode: TargetNative, TunnelID: "awg10"}); err != nil {
			t.Fatal(err)
		}
		if st, err := runScan(t, s, ScanRequest{}); err != nil || st.Error != "" || len(runner.calls) != 1 {
			t.Fatalf("один туннель посчитан дважды: err=%v st=%+v", err, st)
		}
	})
	t.Run("список туннелей недоступен — отказ", func(t *testing.T) {
		s, runner, tun, _, _ := legacyKeyService(t)
		entered, proceed := make(chan struct{}), make(chan struct{})
		s.d.HTTP = func(string) (*http.Client, error) {
			close(entered)
			<-proceed
			return nil, errors.New("API недоступен")
		}
		if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
			t.Fatal(err)
		}
		<-entered
		tun.mu.Lock()
		tun.listErr = errors.New("rci unavailable")
		tun.mu.Unlock()
		close(proceed)
		s.wg.Wait()
		if st := s.ScanSnapshot(); !strings.Contains(st.Error, "rci unavailable") || len(runner.calls) != 0 {
			t.Fatalf("st=%+v calls=%+v", st, runner.calls)
		}
	})
	t.Run("регистрация слота не съедает время скана", func(t *testing.T) {
		s, runner, _, _, _ := legacyKeyService(t)
		oldDeadline, oldGrace := scanDeadline, scanKillGrace
		scanDeadline, scanKillGrace = time.Second, 0
		t.Cleanup(func() { scanDeadline, scanKillGrace = oldDeadline, oldGrace })
		s.d.HTTP = func(string) (*http.Client, error) {
			time.Sleep(1500 * time.Millisecond)
			return nil, errors.New("API недоступен")
		}
		if st, err := runScan(t, s, ScanRequest{}); err != nil || st.Error != "" || len(runner.calls) != 1 {
			t.Fatalf("err=%v st=%+v calls=%+v", err, st, runner.calls)
		}
	})
	t.Run("остановка скана не откатывает на ключ туннеля", func(t *testing.T) {
		s, runner, _, _, log := legacyKeyService(t)
		entered := make(chan struct{})
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				close(entered)
				<-r.Context().Done()
				return nil, r.Context().Err()
			})}, nil
		}
		if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
			t.Fatal(err)
		}
		<-entered
		s.StopScan()
		s.wg.Wait()
		if len(runner.calls) != 0 || log.has("кратко прервёт") {
			t.Fatalf("calls=%+v log=%v", runner.calls, log.msgs)
		}
	})
	t.Run("через другой WARP", func(t *testing.T) {
		s, runner, tun, _, log := legacyKeyService(t)
		s.d.HTTP = failHTTP
		tun.refs[key(TargetNative, "awg50")] = &TunnelRef{Mode: TargetNative, ID: "awg50", Name: "Внешний", Iface: "nwg5",
			Endpoint: "162.159.193.7:2408", IsWarp: true, Running: true, LocalPublicKey: "pub-outer"}
		if _, err := runScan(t, s, ScanRequest{Ifname: "nwg5"}); err != nil || len(runner.calls) != 1 ||
			runner.calls[0].Ifname != "nwg5" || runner.calls[0].PrivateKey != "cHJpdg==" || !log.has(warning) {
			t.Fatalf("err=%v calls=%+v log=%v", err, runner.calls, log.msgs)
		}
	})
	t.Run("внешний на основном ключе — ключ каскада", func(t *testing.T) {
		s, runner, tun, _, log := legacyKeyService(t)
		if err := s.d.Store.SetInnerAccount(&Account{ID: "in", Token: "t", PrivateKey: "aW5uZXI=", PublicKey: "pub-inner"}); err != nil {
			t.Fatal(err)
		}
		tun.refs[key(TargetNative, "awg20")] = &TunnelRef{Mode: TargetNative, ID: "awg20", Name: "Каскад", IsWarp: true, LocalPublicKey: "pub-inner"}
		if _, err := runScan(t, s, ScanRequest{Ifname: "nwg1"}); err != nil || len(runner.calls) != 1 ||
			runner.calls[0].PrivateKey != "aW5uZXI=" || !log.has("скан идёт ключом туннеля \"Каскад\"") {
			t.Fatalf("err=%v calls=%+v log=%v", err, runner.calls, log.msgs)
		}
	})
	t.Run("ключ внешнего неизвестен — без отката", func(t *testing.T) {
		s, runner, tun, _, _ := legacyKeyService(t)
		s.d.HTTP = failHTTP
		tun.refs[key(TargetNative, "awg10")].LocalPublicKey = ""
		if err := s.d.Store.AddTunnelAccount(TunnelAccount{Account: *s.d.Store.Account(), TunnelMode: TargetNative, TunnelID: "awg10"}); err != nil {
			t.Fatal(err)
		}
		if st, err := runScan(t, s, ScanRequest{Ifname: "nwg1"}); err != nil || st.Error == "" || len(runner.calls) != 0 {
			t.Fatalf("err=%v st=%+v calls=%+v", err, st, runner.calls)
		}
	})
	t.Run("через сам туннель его же ключом — никогда", func(t *testing.T) {
		s, runner, _, _, _ := legacyKeyService(t)
		s.d.HTTP = failHTTP
		st, err := runScan(t, s, ScanRequest{Ifname: "nwg1"})
		if err != nil || st.Error == "" || len(runner.calls) != 0 {
			t.Fatalf("err=%v st=%+v calls=%+v", err, st, runner.calls)
		}
	})
}

// Ключ, выбранный сканом, не достаётся параллельному Apply(ReuseAccount), и наоборот.
func TestScanKey_SerializedWithReuseApply(t *testing.T) {
	reuse := ApplyRequest{Action: "create", Mode: TargetNative, Name: "WARP R", Endpoint: "162.159.193.1:2408", ReuseAccount: true}

	t.Run("скан идёт — Apply отказывает", func(t *testing.T) {
		s, _, tun, _ := newTestService(t)
		started, proceed := make(chan struct{}), make(chan struct{})
		s.d.Runner = runnerFunc(func() { close(started); <-proceed })
		if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
			t.Fatal(err)
		}
		<-started
		_, err := s.Apply(context.Background(), reuse)
		close(proceed)
		s.wg.Wait()
		if !errors.Is(err, ErrInvalidInput) || len(tun.created) != 0 {
			t.Fatalf("Apply занял ключ идущего скана: err=%v", err)
		}
		if _, err := s.Apply(context.Background(), reuse); err != nil {
			t.Fatalf("после скана ключ должен освободиться: %v", err)
		}
	})
	t.Run("подбор маскировки идёт — Apply отказывает", func(t *testing.T) {
		s, _, tun, _ := newTestService(t)
		started, proceed := make(chan struct{}), make(chan struct{})
		s.d.Runner = runnerFunc(func() { close(started); <-proceed })
		if err := s.StartFindJunk(FindJunkRequest{I1Profile: "quic", MaxAttempts: 1, PerSubnet: 1}); err != nil {
			t.Fatal(err)
		}
		<-started
		_, err := s.Apply(context.Background(), reuse)
		close(proceed)
		s.wg.Wait()
		if !errors.Is(err, ErrInvalidInput) || len(tun.created) != 0 {
			t.Fatalf("Apply занял ключ подбора: err=%v", err)
		}
		if _, err := s.Apply(context.Background(), reuse); err != nil {
			t.Fatalf("после подбора ключ должен освободиться: %v", err)
		}
	})
	t.Run("автоподмена идёт — Apply отказывает", func(t *testing.T) {
		s, _, tun, prober := newTestService(t)
		started, proceed := make(chan struct{}), make(chan struct{})
		s.d.Runner = runnerFunc(func() { close(started); <-proceed })
		prober.queue = []TraceResult{{Colo: "DME", Loc: "RU", Warp: "on"}, {Colo: "DME", Loc: "RU", Warp: "on"}}
		done := make(chan struct{})
		go func() {
			defer close(done)
			s.checkOnce(context.Background(), testProfile(), &watcherState{})
		}()
		<-started
		_, err := s.Apply(context.Background(), reuse)
		close(proceed)
		<-done
		if !errors.Is(err, ErrInvalidInput) || len(tun.created) != 0 {
			t.Fatalf("Apply занял ключ автоподмены: err=%v", err)
		}
		if _, err := s.Apply(context.Background(), reuse); err != nil {
			t.Fatalf("после автоподмены ключ должен освободиться: %v", err)
		}
	})
	t.Run("Apply создаёт туннель — скан берёт другой ключ", func(t *testing.T) {
		s, runner, tun, _ := newTestService(t)
		entered, proceed := make(chan struct{}), make(chan struct{})
		tun.beforeCreate = func() { close(entered); <-proceed }
		applyCh := make(chan error, 1)
		go func() {
			_, err := s.Apply(context.Background(), reuse)
			applyCh <- err
		}()
		<-entered
		if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolWG}}); err != nil {
			t.Fatal(err)
		}
		time.Sleep(100 * time.Millisecond)
		close(proceed)
		if err := <-applyCh; err != nil {
			t.Fatal(err)
		}
		s.wg.Wait()
		if len(runner.calls) != 1 || runner.calls[0].PrivateKey == "cHJpdg==" {
			t.Fatalf("скан пошёл ключом только что созданного туннеля: %+v", runner.calls)
		}
	})
}

// runnerFunc — сканер, выполняющий fn вместо скана.
type runnerFunc func()

func (runnerFunc) Available() (string, bool) { return "/fake", true }
func (f runnerFunc) Run(context.Context, ScanParams, func(EngineEvent)) error {
	f()
	return nil
}

func TestRegister_LicenseCarriedOrOldRegistrationKept(t *testing.T) {
	ctx := context.Background()
	// prep: учётная запись с WARP+ и клиент, пишущий все запросы (хост, метод, путь, тело, токен).
	prep := func(t *testing.T, old Account, rotate, put int) (*Service, *captureLog, func() []string) {
		s, _, _, _ := newTestService(t)
		log := &captureLog{}
		s.d.Log = log
		if err := s.d.Store.SetAccount(&old); err != nil {
			t.Fatal(err)
		}
		var mu sync.Mutex
		var reqs []string
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				var body []byte
				if r.Body != nil {
					body, _ = io.ReadAll(r.Body)
				}
				host := "cf"
				if r.URL.Host == "relay.example.com" {
					host = "relay"
				}
				mu.Lock()
				reqs = append(reqs, fmt.Sprintf("%s %s %s %s %s", host, r.Method, r.URL.Path, r.Header.Get("Authorization"), body))
				mu.Unlock()
				rec := httptest.NewRecorder()
				rec.Header().Set("Content-Type", "application/json")
				switch {
				case r.Method == http.MethodPatch:
					rec.WriteHeader(rotate)
					_, _ = rec.WriteString("{}")
				case r.Method == http.MethodPut:
					rec.WriteHeader(put)
					_, _ = rec.WriteString("{}")
				case r.Method == http.MethodGet:
					_, _ = rec.WriteString(`{"account_type":"limited","warp_plus":true}`)
				case r.Method == http.MethodPost:
					_, _ = rec.WriteString(`{"id":"new-1","token":"tok-new","warp_enabled":true,"account":{"account_type":"free","license":"free-lic"}}`)
				default:
					_, _ = rec.WriteString("{}")
				}
				return rec.Result(), nil
			})}, nil
		}
		return s, log, func() []string {
			s.wg.Wait()
			mu.Lock()
			defer mu.Unlock()
			return append([]string(nil), reqs...)
		}
	}
	plus := Account{ID: "old-1", Token: "tok-old", PrivateKey: "cHJpdg==", PublicKey: "pub",
		License: "secret-license", WarpPlus: true, AccountType: "limited"}

	t.Run("relay: лицензия и токен не уходят, старая запись не снята", func(t *testing.T) {
		s, log, reqs := prep(t, plus, 200, 200)
		acct, err := s.RegisterWithOptions(ctx, RegisterOptions{RelayURL: "https://relay.example.com"})
		if err != nil || acct.ID != "new-1" || acct.WarpPlus {
			t.Fatalf("acct=%+v err=%v", acct, err)
		}
		for _, r := range reqs() {
			if strings.Contains(r, "secret-license") || strings.Contains(r, "tok-old") || strings.Contains(r, " DELETE ") {
				t.Fatalf("лишний запрос: %s", r)
			}
		}
		if !log.has("Лицензия WARP+ не перенесена") || !log.has("не снята") {
			t.Fatalf("нет предупреждения: %v", log.msgs)
		}
	})
	t.Run("relay без WARP+: старая запись снимается мимо relay", func(t *testing.T) {
		free := plus
		free.WarpPlus, free.AccountType = false, "free"
		s, _, reqs := prep(t, free, 200, 200)
		if _, err := s.RegisterWithOptions(ctx, RegisterOptions{RelayURL: "https://relay.example.com"}); err != nil {
			t.Fatal(err)
		}
		var deleted bool
		for _, r := range reqs() {
			if strings.HasPrefix(r, "relay ") && (strings.Contains(r, "tok-old") || strings.Contains(r, "secret-license")) {
				t.Fatalf("секрет ушёл на relay: %s", r)
			}
			deleted = deleted || strings.HasPrefix(r, "cf DELETE /reg/old-1")
		}
		if !deleted {
			t.Fatal("бесплатная регистрация должна сниматься")
		}
	})
	t.Run("старая запись удалена у Cloudflare: лицензия перенесена", func(t *testing.T) {
		s, _, reqs := prep(t, plus, 404, 200)
		acct, err := s.Register(ctx)
		if err != nil || acct.ID != "new-1" || !acct.WarpPlus || acct.License != "secret-license" {
			t.Fatalf("acct=%+v err=%v reqs=%v", acct, err, reqs())
		}
	})
	t.Run("перенос не удался: предупреждение, регистрация сохранена", func(t *testing.T) {
		s, log, _ := prep(t, plus, 404, 400)
		acct, err := s.Register(ctx)
		if err != nil || acct.ID != "new-1" || acct.WarpPlus || !log.has("не применена") {
			t.Fatalf("acct=%+v err=%v log=%v", acct, err, log.msgs)
		}
	})
}

func TestNormalizeRelayBaseURL_ErrorHidesURL(t *testing.T) {
	for _, raw := range []string{"https://alice:topsecret@relay.example.com:bad", "https://alice:topsecret@relay%zz", "https://alice:topsecret@relay\x7f"} {
		_, err := NormalizeRelayBaseURL(raw)
		if !errors.Is(err, ErrInvalidInput) || strings.Contains(err.Error(), "topsecret") || strings.Contains(err.Error(), "relay.example") {
			t.Fatalf("%q: %v", raw, err)
		}
	}
}

func TestSetLicense_TwoPhaseRecoveryAndErrors(t *testing.T) {
	ctx := context.Background()

	t.Run("PUT успешен, первый GET упал, резервный GET подтвердил WARP+ без повтора PUT", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		var mu sync.Mutex
		var putCount, directGetCount, fbGetCount int
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				mu.Lock()
				defer mu.Unlock()
				if r.Method == http.MethodPut {
					putCount++
					rec := httptest.NewRecorder()
					rec.Header().Set("Content-Type", "application/json")
					_, _ = rec.WriteString(`{"id":"acc-1","premium_data":0,"quota":0,"warp_plus":true}`)
					return rec.Result(), nil
				}
				directGetCount++
				return nil, errors.New("connection reset by peer")
			})}, nil
		}
		s.d.HTTPFallbacks = func(context.Context) []FallbackClient {
			return []FallbackClient{{
				Client: &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
					mu.Lock()
					defer mu.Unlock()
					if r.Method == http.MethodPut {
						putCount++
						t.Errorf("PUT не должен повторяться после успешного первичного PUT")
					}
					fbGetCount++
					rec := httptest.NewRecorder()
					rec.Header().Set("Content-Type", "application/json")
					_, _ = rec.WriteString(`{"account_type":"unlimited","warp_plus":true,"quota":0,"premium_data":0}`)
					return rec.Result(), nil
				})},
			}}
		}

		acct, err := s.SetLicense(ctx, "plus-key-1")
		if err != nil {
			t.Fatalf("SetLicense: %v", err)
		}
		if putCount != 1 || directGetCount < 1 || fbGetCount != 1 {
			t.Fatalf("put=%d directGet=%d fbGet=%d", putCount, directGetCount, fbGetCount)
		}
		if !acct.WarpPlus || acct.LicenseUnverified || acct.AccountType != "unlimited" || acct.License != "plus-key-1" {
			t.Fatalf("unexpected acct: %+v", acct)
		}
	})

	t.Run("PUT вернул квоту > 0, все GET упали: WARP+ подтверждён без потери ключа", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				if r.Method == http.MethodPut {
					rec := httptest.NewRecorder()
					rec.Header().Set("Content-Type", "application/json")
					_, _ = rec.WriteString(`{"id":"acc-1","premium_data":1073741824,"quota":1073741824,"warp_plus":true}`)
					return rec.Result(), nil
				}
				return nil, errors.New("i/o timeout")
			})}, nil
		}

		acct, err := s.SetLicense(ctx, "quota-key")
		if err != nil {
			t.Fatalf("SetLicense: %v", err)
		}
		if !acct.WarpPlus || acct.LicenseUnverified || acct.License != "quota-key" {
			t.Fatalf("unexpected acct: %+v", acct)
		}
	})

	t.Run("PUT принят с неоднозначным v0a4005-ответом и все GET упали: ключ сохранён с LicenseUnverified", func(t *testing.T) {
		dir := t.TempDir()
		st, err := NewStore(dir, plainCipher{})
		if err != nil {
			t.Fatal(err)
		}
		if err := st.SetAccount(&Account{ID: "a1", Token: "tok", PrivateKey: "cHJpdg==", PublicKey: "pub",
			PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.2", AccountType: "free"}); err != nil {
			t.Fatal(err)
		}
		log := &captureLog{}
		s := New(Deps{
			Store: st,
			Log:   log,
			HTTP: func(string) (*http.Client, error) {
				return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
					if r.Method == http.MethodPut {
						rec := httptest.NewRecorder()
						rec.Header().Set("Content-Type", "application/json")
						_, _ = rec.WriteString(`{"id":"acc-1","premium_data":0,"quota":0,"warp_plus":true}`)
						return rec.Result(), nil
					}
					return nil, errors.New("tls handshake timeout")
				})}, nil
			},
			WAN: func(context.Context) (string, bool) { return "eth3", true },
		})
		t.Cleanup(s.Stop)

		acct, err := s.SetLicense(ctx, "unverified-key")
		if err != nil {
			t.Fatalf("SetLicense не должен терять успешный PUT: %v", err)
		}
		if acct.WarpPlus || !acct.LicenseUnverified || acct.License != "unverified-key" {
			t.Fatalf("unexpected acct: %+v", acct)
		}
		if !log.has("подтвердить тариф WARP+ не удалось") {
			t.Fatalf("ожидалось предупреждение в логе: %v", log.msgs)
		}
		reloaded, err := NewStore(dir, plainCipher{})
		if err != nil {
			t.Fatal(err)
		}
		got := reloaded.Account()
		if got == nil || !got.LicenseUnverified || got.License != "unverified-key" {
			t.Fatalf("LicenseUnverified/License не сохранились на диске: %+v", got)
		}
	})

	t.Run("403 лимит устройств (code 1014) не перебирает фоллбэки и форматирует понятную ошибку", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		var directCalls, fbCalls int
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				directCalls++
				rec := httptest.NewRecorder()
				rec.WriteHeader(http.StatusForbidden)
				_, _ = rec.WriteString(`{"result":null,"success":false,"errors":[{"code":1014,"message":"Too many connected devices"}],"messages":[]}`)
				return rec.Result(), nil
			})}, nil
		}
		s.d.HTTPFallbacks = func(context.Context) []FallbackClient {
			return []FallbackClient{{
				Client: &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
					fbCalls++
					return nil, errors.New("should not be called")
				})},
			}}
		}

		_, err := s.SetLicense(ctx, "full-key")
		if err == nil {
			t.Fatal("ожидалась ошибка лимита устройств")
		}
		if directCalls != 1 || fbCalls != 0 {
			t.Fatalf("ожидался 1 вызов без перебора фоллбэков: direct=%d fb=%d", directCalls, fbCalls)
		}
		if !strings.Contains(err.Error(), "лимит устройств") || !strings.Contains(err.Error(), "HTTP 403") {
			t.Fatalf("неожиданный текст ошибки: %v", err)
		}
	})

	t.Run("обычный WAF 403 по-прежнему пробует фоллбэк", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		var fbCalls int
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				rec := httptest.NewRecorder()
				rec.WriteHeader(http.StatusForbidden)
				_, _ = rec.WriteString(`<html>Access denied</html>`)
				return rec.Result(), nil
			})}, nil
		}
		s.d.HTTPFallbacks = func(context.Context) []FallbackClient {
			return []FallbackClient{{
				Client: &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
					fbCalls++
					rec := httptest.NewRecorder()
					rec.Header().Set("Content-Type", "application/json")
					if r.Method == http.MethodPut {
						_, _ = rec.WriteString(`{}`)
					} else {
						_, _ = rec.WriteString(`{"account_type":"limited","warp_plus":true,"quota":100}`)
					}
					return rec.Result(), nil
				})},
			}}
		}

		acct, err := s.SetLicense(ctx, "ok-key")
		if err != nil || !acct.WarpPlus || fbCalls == 0 {
			t.Fatalf("WAF 403 должен был перейти на фоллбэк: acct=%+v err=%v fb=%d", acct, err, fbCalls)
		}
	})

	t.Run("пустой ключ отвергается локально как ErrInvalidInput без сетевых вызовов", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		netCalls := 0
		s.d.HTTP = func(string) (*http.Client, error) {
			netCalls++
			return nil, errors.New("should not dial")
		}
		if _, err := s.SetLicense(ctx, "   "); !errors.Is(err, ErrInvalidInput) || netCalls != 0 {
			t.Fatalf("err=%v netCalls=%d", err, netCalls)
		}
	})

	t.Run("429 и 403 Too many requests не путаются с лимитом устройств и идут на фоллбэк", func(t *testing.T) {
		for _, status := range []int{http.StatusTooManyRequests, http.StatusForbidden} {
			s, _, _, _ := newTestService(t)
			var fbCalls int
			s.d.HTTP = func(string) (*http.Client, error) {
				return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
					rec := httptest.NewRecorder()
					rec.WriteHeader(status)
					_, _ = rec.WriteString(`{"success":false,"errors":[{"code":1015,"message":"Too many requests"}]}`)
					return rec.Result(), nil
				})}, nil
			}
			s.d.HTTPFallbacks = func(context.Context) []FallbackClient {
				return []FallbackClient{{
					Client: &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
						fbCalls++
						rec := httptest.NewRecorder()
						rec.Header().Set("Content-Type", "application/json")
						if r.Method == http.MethodPut {
							_, _ = rec.WriteString(`{}`)
						} else {
							_, _ = rec.WriteString(`{"account_type":"unlimited","warp_plus":true}`)
						}
						return rec.Result(), nil
					})},
				}}
			}

			acct, err := s.SetLicense(ctx, "rate-key")
			if err != nil || !acct.WarpPlus || fbCalls == 0 {
				t.Fatalf("HTTP %d Too many requests должен уходить на фоллбэк: acct=%+v err=%v fb=%d", status, acct, err, fbCalls)
			}

			// И если фоллбэков нет, текст ошибки НЕ должен утверждать про лимит устройств WARP+.
			s.d.HTTPFallbacks = nil
			_, err = s.SetLicense(ctx, "rate-key")
			if err == nil || strings.Contains(err.Error(), "лимит устройств") {
				t.Fatalf("HTTP %d Too many requests ошибочно отформатирован как лимит устройств: %v", status, err)
			}
		}
	})

	t.Run("403 лимит устройств в JSON длиннее 300 байт всё равно разбирается до усечения", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		var fbCalls int
		pad := strings.Repeat("x", 360)
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				rec := httptest.NewRecorder()
				rec.WriteHeader(http.StatusForbidden)
				_, _ = fmt.Fprintf(rec, `{"result":null,"success":false,"messages":["%s"],"errors":[{"code":1014,"message":"Too many connected devices"}]}`, pad)
				return rec.Result(), nil
			})}, nil
		}
		s.d.HTTPFallbacks = func(context.Context) []FallbackClient {
			return []FallbackClient{{
				Client: &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
					fbCalls++
					return nil, errors.New("should not retry permanent 403")
				})},
			}}
		}

		_, err := s.SetLicense(ctx, "long-403-key")
		if err == nil || fbCalls != 0 || !strings.Contains(err.Error(), "лимит устройств") {
			t.Fatalf("err=%v fbCalls=%d", err, fbCalls)
		}
	})

	t.Run("carryLicense через ProxyURL маскирует пароль прокси в verifyErr при сбое GET", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		log := &captureLog{}
		s.d.Log = log
		proxyURL := "socks5://alice:topsecretpass@127.0.0.1:1080"
		s.d.HTTPProxyClient = func(raw string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				if r.Method == http.MethodPut {
					rec := httptest.NewRecorder()
					rec.Header().Set("Content-Type", "application/json")
					_, _ = rec.WriteString(`{"id":"acc-1","premium_data":0,"quota":0,"warp_plus":true}`)
					return rec.Result(), nil
				}
				return nil, fmt.Errorf("proxyconnect %s: %w", raw, context.Canceled)
			})}, nil
		}
		old := &Account{ID: "old-1", Token: "tok-old", License: "lic-1", WarpPlus: true}
		fresh := &Account{ID: "new-1", Token: "tok-new"}
		if ok := s.carryLicense(ctx, RegisterOptions{ProxyURL: proxyURL}, old, fresh); !ok {
			t.Fatal("carryLicense должен вернуть true после успешного PUT")
		}
		if !fresh.LicenseUnverified {
			t.Fatalf("ожидался LicenseUnverified=true: %+v", fresh)
		}
		for _, msg := range log.msgs {
			if strings.Contains(msg, "topsecretpass") {
				t.Fatalf("пароль прокси утёк в журнал: %s", msg)
			}
		}
		if !log.has("подтвердить тариф не удалось") {
			t.Fatalf("ожидалось предупреждение в журнале: %v", log.msgs)
		}
	})
}

func TestRegisterAccount_FreeLicenseNotStoredAndNotCarriedToTunnels(t *testing.T) {
	ctx := context.Background()
	s, _, _, _ := newTestService(t)
	var mu sync.Mutex
	var putPaths []string
	s.d.HTTP = func(string) (*http.Client, error) {
		return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
			mu.Lock()
			defer mu.Unlock()
			rec := httptest.NewRecorder()
			rec.Header().Set("Content-Type", "application/json")
			switch r.Method {
			case http.MethodPost:
				_, _ = fmt.Fprintf(rec, `{"id":"free-1","token":"tok-1","warp_enabled":true,"account":{"account_type":"free","warp_plus":true,"quota":0,"premium_data":0,"license":"auto-free-key"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.2"}}}}`, WarpPeerPublicKey)
			case http.MethodPut:
				putPaths = append(putPaths, r.URL.Path)
				_, _ = rec.WriteString(`{}`)
			default:
				_, _ = rec.WriteString(`{"account_type":"free","warp_plus":true,"quota":0}`)
			}
			return rec.Result(), nil
		})}, nil
	}

	// 1. Новая бесплатная регистрация не сохраняет автосгенерированный license.
	if err := s.d.Store.SetAccount(nil); err != nil {
		t.Fatal(err)
	}
	regAcct, err := s.Register(ctx)
	if err != nil {
		t.Fatalf("Register: %v", err)
	}
	if regAcct.WarpPlus || regAcct.License != "" {
		t.Fatalf("бесплатная регистрация не должна хранить автосгенерированный license: %+v", regAcct)
	}

	// 2. Унаследованная со старой версии бесплатная запись (account_type="free", license!=""):
	// создание туннеля не отправляет PUT /account и не выдаёт предупреждений.
	regAcct.License = "legacy-auto-free-key"
	regAcct.AccountType = "free"
	regAcct.WarpPlus = false
	if err := s.d.Store.SetAccount(regAcct); err != nil {
		t.Fatal(err)
	}
	res, err := s.Apply(ctx, ApplyRequest{
		Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
	})
	if err != nil {
		t.Fatalf("Apply create: %v", err)
	}
	if res.LicenseWarning != "" {
		t.Fatalf("для бесплатной учётки не ожидалось LicenseWarning: %q", res.LicenseWarning)
	}
	if len(putPaths) != 0 {
		t.Fatalf("бесплатный ключ не должен переноситься на туннель: putPaths=%v", putPaths)
	}
}

func TestApplyCreate_LicenseWarnings(t *testing.T) {
	ctx := context.Background()

	t.Run("отказ 403 лимит устройств при переносе WARP+ на туннель попадает в ApplyResult.LicenseWarning", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		acct := s.d.Store.Account()
		acct.License = "plus-key"
		acct.WarpPlus = true
		acct.AccountType = "unlimited"
		if err := s.d.Store.SetAccount(acct); err != nil {
			t.Fatal(err)
		}
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				rec := httptest.NewRecorder()
				rec.Header().Set("Content-Type", "application/json")
				switch r.Method {
				case http.MethodPost:
					_, _ = fmt.Fprintf(rec, `{"id":"tun-1","token":"tok-t1","warp_enabled":true,"account":{"account_type":"free"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.2"}}}}`, WarpPeerPublicKey)
				case http.MethodPut:
					rec.WriteHeader(http.StatusForbidden)
					_, _ = rec.WriteString(`{"success":false,"errors":[{"code":1014,"message":"Too many connected devices"}]}`)
				default:
					_, _ = rec.WriteString(`{}`)
				}
				return rec.Result(), nil
			})}, nil
		}

		res, err := s.Apply(ctx, ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
		})
		if err != nil {
			t.Fatalf("Apply create: %v", err)
		}
		if res.Tunnel == nil || res.LicenseWarning != LicenseWarnDeviceLimit {
			t.Fatalf("ожидалось предупреждение о лимите устройств: %+v", res)
		}
	})

	t.Run("Cloudflare оставил туннель на free-тарифе при WARP+ основном аккаунте", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		acct := s.d.Store.Account()
		acct.License = "plus-key"
		acct.WarpPlus = true
		acct.AccountType = "unlimited"
		if err := s.d.Store.SetAccount(acct); err != nil {
			t.Fatal(err)
		}
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				rec := httptest.NewRecorder()
				rec.Header().Set("Content-Type", "application/json")
				switch r.Method {
				case http.MethodPost:
					_, _ = fmt.Fprintf(rec, `{"id":"tun-2","token":"tok-t2","warp_enabled":true,"account":{"account_type":"free"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.2"}}}}`, WarpPeerPublicKey)
				case http.MethodPut:
					_, _ = rec.WriteString(`{}`)
				case http.MethodGet:
					_, _ = rec.WriteString(`{"account_type":"free","warp_plus":true,"quota":0}`)
				default:
					_, _ = rec.WriteString(`{}`)
				}
				return rec.Result(), nil
			})}, nil
		}

		res, err := s.Apply(ctx, ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
		})
		if err != nil {
			t.Fatalf("Apply create: %v", err)
		}
		if res.LicenseWarning != LicenseWarnFreeTier {
			t.Fatalf("ожидалось предупреждение о free-тарифе: %+v", res)
		}
	})

	t.Run("основной аккаунт WARP+ без сохранённого ключа предупреждает пользователя", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		acct := s.d.Store.Account()
		acct.License = ""
		acct.WarpPlus = true
		acct.AccountType = "limited"
		if err := s.d.Store.SetAccount(acct); err != nil {
			t.Fatal(err)
		}

		res, err := s.Apply(ctx, ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
		})
		if err != nil {
			t.Fatalf("Apply create: %v", err)
		}
		if res.LicenseWarning != LicenseWarnNoKey {
			t.Fatalf("ожидалось предупреждение об отсутствии ключа: %+v", res)
		}
	})

	t.Run("ReuseAccount с неподтверждённой лицензией возвращает LicenseWarning", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		acct := s.d.Store.Account()
		acct.License = "pending-key"
		acct.WarpPlus = false
		acct.LicenseUnverified = true
		if err := s.d.Store.SetAccount(acct); err != nil {
			t.Fatal(err)
		}

		res, err := s.Apply(ctx, ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative, ReuseAccount: true,
		})
		if err != nil {
			t.Fatalf("Apply create reuse: %v", err)
		}
		if !res.AccountReused || res.LicenseWarning != LicenseWarnUnverified {
			t.Fatalf("ожидалось предупреждение о неподтверждённом тарифе: %+v", res)
		}
	})

	t.Run("основной аккаунт с LicenseUnverified и free-ответом на туннеле возвращает LicenseWarning", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		acct := s.d.Store.Account()
		acct.License = "pending-key"
		acct.WarpPlus = false
		acct.AccountType = ""
		acct.LicenseUnverified = true
		if err := s.d.Store.SetAccount(acct); err != nil {
			t.Fatal(err)
		}
		s.d.HTTP = func(string) (*http.Client, error) {
			return &http.Client{Transport: guardRoundTripper(func(r *http.Request) (*http.Response, error) {
				rec := httptest.NewRecorder()
				rec.Header().Set("Content-Type", "application/json")
				switch r.Method {
				case http.MethodPost:
					_, _ = fmt.Fprintf(rec, `{"id":"tun-3","token":"tok-t3","warp_enabled":true,"account":{"account_type":"free"},"config":{"client_id":"AQID","peers":[{"public_key":%q}],"interface":{"addresses":{"v4":"172.16.0.2"}}}}`, WarpPeerPublicKey)
				case http.MethodPut:
					_, _ = rec.WriteString(`{}`)
				case http.MethodGet:
					_, _ = rec.WriteString(`{"account_type":"free","warp_plus":true,"quota":0}`)
				default:
					_, _ = rec.WriteString(`{}`)
				}
				return rec.Result(), nil
			})}, nil
		}

		res, err := s.Apply(ctx, ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
		})
		if err != nil {
			t.Fatalf("Apply create: %v", err)
		}
		if res.LicenseWarning != LicenseWarnFreeTier {
			t.Fatalf("ожидалось предупреждение о free-тарифе для LicenseUnverified: %+v", res)
		}
	})

	t.Run("основной аккаунт с LicenseUnverified и пустым ключом возвращает LicenseWarning", func(t *testing.T) {
		s, _, _, _ := newTestService(t)
		acct := s.d.Store.Account()
		acct.License = ""
		acct.WarpPlus = false
		acct.LicenseUnverified = true
		if err := s.d.Store.SetAccount(acct); err != nil {
			t.Fatal(err)
		}

		res, err := s.Apply(ctx, ApplyRequest{
			Action: "create", Endpoint: "162.159.193.9:2408", Mode: TargetNative,
		})
		if err != nil {
			t.Fatalf("Apply create: %v", err)
		}
		if res.LicenseWarning != LicenseWarnNoKey {
			t.Fatalf("ожидалось предупреждение об отсутствии ключа для LicenseUnverified: %+v", res)
		}
	})
}

func TestShouldCarryLicense_ImportedWithoutTier(t *testing.T) {
	priv, _, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	a, err := ParseAccountImport("access_token = 'tok-abcdef-123456'\ndevice_id = '11111111-2222-3333-4444-555555555555'\nlicense_key = 'abcd1234-efgh5678-ijkl9012'\nprivate_key = '" + priv + "'\n")
	if err != nil {
		t.Fatal(err)
	}
	if !shouldCarryLicense(a) {
		t.Fatalf("ключ из файла без тарифа должен переноситься: type=%q imported=%v", a.AccountType, a.Imported)
	}
}

func TestLicenseErrorMapping_OnlyLicenseRequest(t *testing.T) {
	other := &apiStatusError{Code: http.StatusBadRequest, Body: "x", CFCode: 1046, CFMessage: "Invalid license"}
	if strings.Contains(other.Error(), "ключ лицензии") || licenseWarningFor(other) != LicenseWarnNotApplied {
		t.Fatalf("ответ не на привязку ключа не должен толковаться как лицензионный: %v", other)
	}
	other.License = true
	if !strings.Contains(other.Error(), "неверный ключ") || licenseWarningFor(other) != LicenseWarnInvalidKey {
		t.Fatalf("отказ по ключу не распознан: %v", other)
	}
}

func TestApply_ViaMasqueCascadeAndRouteTunnel(t *testing.T) {
	ctx := context.Background()
	st, err := NewStore(t.TempDir(), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	priv, pub, _ := GenerateKeyPair()
	if err := st.SetAccount(&Account{
		ID:            "acct-primary",
		Token:         "tok-primary",
		PrivateKey:    priv,
		PublicKey:     pub,
		PeerPublicKey: WarpPeerPublicKey,
		AddressV4:     "172.16.0.2",
		HasToken:      true,
	}); err != nil {
		t.Fatal(err)
	}
	if err := st.SaveMasqueTunnel(MasqueTunnel{
		ID:        "masque-outer1",
		Name:      "WARP MASQUE DME",
		Enabled:   true,
		OpkgIndex: 10,
		Iface:     "opkgtun10",
		NDMSName:  "OpkgTun10",
		AddressV4: "172.16.0.2",
		Endpoint:  "162.159.198.2:443",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: MasqueDefaultSNI, Port: 443},
	}); err != nil {
		t.Fatal(err)
	}

	ops := &fakeTunnels{refs: map[string]*TunnelRef{}}
	svc := New(Deps{
		Store:   st,
		Tunnels: ops,
	})
	defer svc.Stop()

	routeRef := svc.resolveRouteTunnel(ctx, "opkgtun10")
	if routeRef == nil || routeRef.Mode != TargetMasque || routeRef.ID != "masque-outer1" || routeRef.Running {
		t.Fatalf("resolveRouteTunnel(opkgtun10) stopped = %+v, want Running=false", routeRef)
	}

	svc.masque.mu.Lock()
	svc.masque.procs["masque-outer1"] = &masqueProcState{running: true}
	svc.masque.mu.Unlock()
	routeRef = svc.resolveRouteTunnel(ctx, "opkgtun10")
	if routeRef == nil || !routeRef.Running {
		t.Fatalf("resolveRouteTunnel(opkgtun10) running = %+v, want Running=true", routeRef)
	}

	scanAcct, err := svc.pickScanAccount(ctx, routeRef)
	if err != nil || scanAcct == nil || scanAcct.PublicKey != pub || st.InnerAccount() != nil {
		t.Fatalf("pickScanAccount via MASQUE unused primary: acct=%+v err=%v inner=%+v", scanAcct, err, st.InnerAccount())
	}

	res, err := svc.Apply(ctx, ApplyRequest{
		Action:       "create",
		Endpoint:     "162.159.193.9:2408",
		Mode:         TargetNative,
		Protocol:     ProtocolAWG,
		ViaMode:      TargetMasque,
		ViaID:        "masque-outer1",
		ReuseAccount: true,
	})
	if err != nil {
		t.Fatalf("Apply WARP-in-WARP via TargetMasque failed: %v", err)
	}
	if res.Tunnel == nil || len(ops.createdOpts) != 1 || ops.createdOpts[0].ViaMode != TargetMasque || ops.createdOpts[0].ViaID != "masque-outer1" {
		t.Fatalf("unexpected Apply result=%+v opts=%+v", res, ops.createdOpts)
	}
	if len(ops.created) != 1 || !strings.Contains(ops.created[0], "MTU = 1220") {
		t.Fatalf("expected nested MTU 1220, got=%v", ops.created)
	}

	scanAcctFallback, err := svc.pickScanAccount(ctx, routeRef)
	if err != nil || scanAcctFallback == nil || scanAcctFallback.PublicKey != pub {
		t.Fatalf("pickScanAccount via MASQUE fallback: acct=%+v err=%v", scanAcctFallback, err)
	}
}
