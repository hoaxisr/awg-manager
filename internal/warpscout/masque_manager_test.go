package warpscout

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
)

type fakeMasqueRuntime struct {
	mu           sync.Mutex
	supported    bool
	nextIdx      int
	calls        []string
	failConfig   error
	failKernel   error
	failDefRoute error
	failDelete   error
}

func (f *fakeMasqueRuntime) record(call string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.calls = append(f.calls, call)
}

func (f *fakeMasqueRuntime) snapshotCalls() []string {
	f.mu.Lock()
	defer f.mu.Unlock()
	return slices.Clone(f.calls)
}

func (f *fakeMasqueRuntime) Supported() bool { return f.supported }

func (f *fakeMasqueRuntime) ReserveIndex(_ context.Context, id, _ string) (int, func(), error) {
	f.record("reserve:" + id)
	f.mu.Lock()
	if f.nextIdx == 0 {
		f.nextIdx = 12
	}
	idx := f.nextIdx
	f.nextIdx++
	f.mu.Unlock()
	return idx, func() {}, nil
}

func (f *fakeMasqueRuntime) EnsureNDMS(_ context.Context, ndmsName, ifaceName, _, _ string) error {
	f.record("ensure:" + ndmsName + ":" + ifaceName)
	return nil
}

func (f *fakeMasqueRuntime) ConfigureNDMS(_ context.Context, ndmsName, ifaceName, addrV4 string, _ int, defaultRoute bool) error {
	f.record(fmt.Sprintf("configure:%s:%s:%s:def=%v", ndmsName, ifaceName, addrV4, defaultRoute))
	return f.failConfig
}

func (f *fakeMasqueRuntime) ApplyKernelIface(_ context.Context, ifaceName, addrV4 string, _ int) error {
	f.record("kernel:" + ifaceName + ":" + addrV4)
	return f.failKernel
}

func (f *fakeMasqueRuntime) SetDefaultRouteNDMS(_ context.Context, ndmsName, _, _ string, enabled bool) error {
	f.record(fmt.Sprintf("default-route:%s:%v", ndmsName, enabled))
	return f.failDefRoute
}

func (f *fakeMasqueRuntime) DownNDMS(_ context.Context, ndmsName, _, _ string) error {
	f.record("down:" + ndmsName)
	return nil
}

func (f *fakeMasqueRuntime) DeleteNDMS(_ context.Context, ndmsName, _, _ string) error {
	f.record("delete:" + ndmsName)
	return f.failDelete
}

func (f *fakeMasqueRuntime) RenameNDMS(_ context.Context, ndmsName, newDesc, _ string) error {
	f.record("rename:" + ndmsName + ":" + newDesc)
	return nil
}

type fakeMasqueProc struct {
	doneCh  chan struct{}
	stopped bool
	pid     int
	mu      sync.Mutex
}

func newFakeMasqueProc() *fakeMasqueProc {
	return &fakeMasqueProc{doneCh: make(chan struct{})}
}

func (p *fakeMasqueProc) Done() <-chan struct{} { return p.doneCh }
func (p *fakeMasqueProc) Err() error            { return nil }
func (p *fakeMasqueProc) Output() string        { return "mock proc output" }
func (p *fakeMasqueProc) PID() int              { return p.pid }
func (p *fakeMasqueProc) Stop(_ time.Duration) {
	p.mu.Lock()
	if !p.stopped {
		p.stopped = true
		close(p.doneCh)
	}
	p.mu.Unlock()
}

func setupTestMasqueService(t *testing.T, rt MasqueRuntime) (*Service, string) {
	t.Helper()
	dir := t.TempDir()
	st, err := NewStore(dir, NewLocalCipher(dir))
	if err != nil {
		t.Fatal(err)
	}
	usqueBin := filepath.Join(dir, "usque")
	if err := os.WriteFile(usqueBin, []byte("#!/bin/sh\n"), 0o755); err != nil {
		t.Fatal(err)
	}

	const pemPub = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE1234567890abcdef\n-----END PUBLIC KEY-----"
	apiSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.ReadAll(r.Body)
		if r.Method == http.MethodPost {
			_ = json.NewEncoder(w).Encode(map[string]any{"id": "11111111-2222-3333-4444-555555555555", "token": "t-1"})
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{
			"id": "11111111-2222-3333-4444-555555555555",
			"config": map[string]any{
				"peers": []any{map[string]any{
					"public_key": pemPub,
					"endpoint":   map[string]any{"v4": "162.159.198.1:0"},
				}},
				"interface": map[string]any{"addresses": map[string]any{"v4": "172.16.0.2"}},
			},
		})
	}))
	t.Cleanup(apiSrv.Close)

	prevBase := cfAPIBase
	prevAlt := cfAPIBaseAlt
	cfAPIBase = apiSrv.URL
	cfAPIBaseAlt = ""
	t.Cleanup(func() {
		cfAPIBase = prevBase
		cfAPIBaseAlt = prevAlt
	})

	svc := New(Deps{
		Store:         st,
		MasqueRuntime: rt,
		HTTP:          func(string) (*http.Client, error) { return apiSrv.Client(), nil },
	})
	svc.usque.candidates = []string{usqueBin}
	svc.usque.installPath = usqueBin
	svc.usque.versionFn = func(context.Context, string) string { return "usque 4.2.1" }
	svc.masque.preStartFn = func(context.Context, string, string, string) error { return nil }
	t.Cleanup(svc.Stop)
	return svc, dir
}

func TestMasqueManager_CreateF569OrderSwapStopAndDelete(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 14}
	svc, dir := setupTestMasqueService(t, rt)

	var spawnArgs [][]string
	svc.masque.spawnFn = func(_ string, args []string) (masqueProcessHandle, error) {
		rt.record("spawn:" + strings.Join(args, " "))
		spawnArgs = append(spawnArgs, slices.Clone(args))
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(_ context.Context, iface string, _ masqueProcessHandle) error {
		rt.record("wait:" + iface)
		return nil
	}

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:     "WARP MASQUE HEL",
		Endpoint: "162.159.198.1:443",
		Masque:   MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil {
		t.Fatalf("Create failed: %v", err)
	}
	if tun.OpkgIndex != 14 || tun.Iface != "opkgtun14" || tun.NDMSName != "OpkgTun14" {
		t.Fatalf("unexpected tunnel identity: %+v", tun)
	}

	// F569: ensure:OpkgTun14 должен быть строго ДО spawn, а configure:OpkgTun14 — строго ПОСЛЕ wait:opkgtun14.
	calls := rt.snapshotCalls()
	ensureIdx := slices.Index(calls, "ensure:OpkgTun14:opkgtun14")
	spawnIdx := slices.IndexFunc(calls, func(s string) bool { return strings.HasPrefix(s, "spawn:") })
	waitIdx := slices.Index(calls, "wait:opkgtun14")
	cfgIdx := slices.Index(calls, "configure:OpkgTun14:opkgtun14:172.16.0.2:def=true")
	if ensureIdx < 0 || spawnIdx < 0 || waitIdx < 0 || cfgIdx < 0 || !(ensureIdx < spawnIdx && spawnIdx < waitIdx && waitIdx < cfgIdx) {
		t.Fatalf("F569 call order violated: %v", calls)
	}

	// Конфиг usque должен лежать с правами 0600 внутри run/usque (исключён из бэкапов).
	cfgPath := filepath.Join(dir, "run", "usque", tun.ID+".json")
	if st, err := os.Stat(cfgPath); err != nil || st.Mode().Perm() != 0o600 {
		t.Fatalf("expected runtime config with 0600 perms, got err=%v st=%v", err, st)
	}

	// Swap на http2 сохраняет OpkgIndex=14 и добавляет --http2.
	if err := svc.masque.Swap(context.Background(), tun.ID, "162.159.198.2:443", MasqueParams{
		Transport: MasqueTransportHTTP2, SNI: "vk.com", Port: 443,
	}); err != nil {
		t.Fatalf("Swap failed: %v", err)
	}
	afterSwap, ok := svc.d.Store.GetMasqueTunnel(tun.ID)
	if !ok || afterSwap.OpkgIndex != 14 || afterSwap.Masque.Transport != MasqueTransportHTTP2 || afterSwap.Masque.SNI != "vk.com" {
		t.Fatalf("unexpected tunnel after swap: %+v", afterSwap)
	}
	if len(spawnArgs) < 2 || !slices.Contains(spawnArgs[1], "--http2") || !slices.Contains(spawnArgs[1], "vk.com") {
		t.Fatalf("expected --http2 and vk.com in second spawn args, got %v", spawnArgs)
	}

	// Stop снимает процесс, чистит runtime-конфиг и выставляет Enabled=false.
	if err := svc.masque.Stop(context.Background(), tun.ID); err != nil {
		t.Fatalf("Stop failed: %v", err)
	}
	if _, err := os.Stat(cfgPath); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("runtime config file still present after Stop")
	}
	afterStop, _ := svc.d.Store.GetMasqueTunnel(tun.ID)
	if afterStop.Enabled {
		t.Fatal("expected Enabled=false after explicit Stop")
	}

	// Delete сносит NDMS и запись в хранилище.
	if err := svc.masque.Delete(context.Background(), tun.ID); err != nil {
		t.Fatalf("Delete failed: %v", err)
	}
	if got := svc.d.Store.MasqueTunnels(); len(got) != 0 {
		t.Fatalf("expected store empty after Delete, got %d", len(got))
	}
}

func TestMasqueManager_CreateRollbackOnStartFailure(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 15, failConfig: errors.New("rci error")}
	svc, dir := setupTestMasqueService(t, rt)

	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}

	_, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "Rollback Test",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	})
	if err == nil {
		t.Fatal("expected Create to fail when ConfigureNDMS fails")
	}
	if got := svc.d.Store.MasqueTunnels(); len(got) != 0 {
		t.Fatalf("expected store rollback on failed Create, got %d tunnels", len(got))
	}
	calls := rt.snapshotCalls()
	if !slices.Contains(calls, "delete:OpkgTun15") {
		t.Fatalf("expected DeleteNDMS rollback, calls=%v", calls)
	}
	if entries, _ := os.ReadDir(filepath.Join(dir, "usque-runtime")); len(entries) != 0 {
		t.Fatalf("expected runtime usque configs cleaned up, got %d files", len(entries))
	}
}

func TestMasqueManager_StopAllPreservesEnabled(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 16}
	svc, _ := setupTestMasqueService(t, rt)
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "Shutdown Preserves Enabled",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	})
	if err != nil {
		t.Fatal(err)
	}
	svc.masque.StopAll()

	got, ok := svc.d.Store.GetMasqueTunnel(tun.ID)
	if !ok || !got.Enabled {
		t.Fatalf("StopAll must preserve Enabled=true for next boot, got %+v", got)
	}
	statuses := svc.masque.Statuses()
	if len(statuses) != 1 || statuses[0].Running {
		t.Fatalf("expected status Running=false after StopAll, got %+v", statuses)
	}
}

func TestMasqueManager_EmptyIDReturnsErrInvalidInput(t *testing.T) {
	svc, _ := setupTestMasqueService(t, &fakeMasqueRuntime{supported: true, nextIdx: 17})
	ctx := context.Background()

	for name, err := range map[string]error{
		"Start":  svc.masque.Start(ctx, "  "),
		"Stop":   svc.masque.Stop(ctx, ""),
		"Delete": svc.masque.Delete(ctx, "\t"),
		"Swap":   svc.masque.Swap(ctx, "", "", MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"}),
		"Rename": svc.masque.Rename(ctx, " ", "New Name"),
	} {
		if !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("%s(\"\") expected ErrInvalidInput, got %v", name, err)
		}
	}
}

func TestMasqueManager_StartDuringBackoffCancelsSupervisorAndKeepsTunnelRefRunning(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 18}
	svc, _ := setupTestMasqueService(t, rt)

	proc1 := newFakeMasqueProc()
	proc2 := newFakeMasqueProc()
	var mu sync.Mutex
	spawns := 0
	inSleep := make(chan struct{}, 2)
	releaseSleep := make(chan struct{})

	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		mu.Lock()
		defer mu.Unlock()
		spawns++
		if spawns == 1 {
			return proc1, nil
		}
		return proc2, nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}
	svc.masque.sleepFn = func(ctx context.Context, _ time.Duration) error {
		select {
		case inSleep <- struct{}{}:
		default:
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-releaseSleep:
			return nil
		}
	}

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "Backoff Test",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	})
	if err != nil {
		t.Fatal(err)
	}

	// Эмулируем падение первого процесса и вход супервизора в backoff.
	proc1.Stop(0)
	<-inSleep

	refs := svc.masque.TunnelRefs()
	if len(refs) != 1 || !refs[0].Running {
		t.Fatalf("TunnelRefs during reconnect backoff must report Running=true, got %+v", refs)
	}

	// Повторный Start должен прервать старый супервизор и запустить ровно один новый процесс.
	if err := svc.masque.Start(context.Background(), tun.ID); err != nil {
		t.Fatalf("Start during backoff failed: %v", err)
	}
	close(releaseSleep)

	mu.Lock()
	gotSpawns := spawns
	mu.Unlock()
	if gotSpawns != 2 {
		t.Fatalf("expected exactly 2 spawns (no duplicate supervisor), got %d", gotSpawns)
	}

	_ = svc.masque.Stop(context.Background(), tun.ID)
}

func TestMasqueManager_SwapFailurePreservesSupervisorWhenEnabled(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 19}
	svc, dir := setupTestMasqueService(t, rt)

	proc1 := newFakeMasqueProc()
	proc3 := newFakeMasqueProc()
	var mu sync.Mutex
	spawns := 0
	recovered := make(chan struct{})

	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		mu.Lock()
		defer mu.Unlock()
		spawns++
		switch spawns {
		case 1:
			return proc1, nil
		case 2:
			return nil, errors.New("temporary swap error")
		default:
			select {
			case <-recovered:
			default:
				close(recovered)
			}
			return proc3, nil
		}
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}
	svc.masque.sleepFn = func(ctx context.Context, _ time.Duration) error {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(10 * time.Millisecond):
			return nil
		}
	}

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "Swap Recovery",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	})
	if err != nil {
		t.Fatal(err)
	}

	runtimeInfo, statErr := os.Stat(filepath.Join(dir, "run", "usque"))
	if statErr != nil {
		t.Fatalf("expected run/usque dir to exist: %v", statErr)
	}
	if runtimeInfo.Mode().Perm() != 0o700 {
		t.Fatalf("expected run/usque mode 0700, got %v", runtimeInfo.Mode().Perm())
	}

	swapErr := svc.masque.Swap(context.Background(), tun.ID, "162.159.198.2:443", MasqueParams{
		Transport: MasqueTransportHTTP2,
		SNI:       "vk.com",
		Port:      443,
	})
	if swapErr == nil {
		t.Fatal("expected Swap to return start failure")
	}

	// Несмотря на временную ошибку Swap, супервизор должен сам поднять туннель на следующей попытке.
	select {
	case <-recovered:
	case <-time.After(10 * time.Second):
		t.Fatal("supervisor did not retry after Swap failure while Enabled=true")
	}
}

func TestApply_SwapMasqueValidation(t *testing.T) {
	svc, _ := setupTestMasqueService(t, &fakeMasqueRuntime{supported: true, nextIdx: 20})
	ctx := context.Background()

	// Несовместимое сочетание mode != masque и protocol == masque при nil Tunnels должно возвращать ErrInvalidInput без паники.
	if _, err := svc.Apply(ctx, ApplyRequest{
		Action:   "swap",
		Mode:     TargetKernel,
		TargetID: "awg9",
		Endpoint: "162.159.193.1:2408",
		Protocol: ProtocolMasque,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for swap kernel+masque, got %v", err)
	}

	// swap mode=masque с filters.protocol=masque на non-masque тоже должен отвергаться как ErrInvalidInput.
	if _, err := svc.Apply(ctx, ApplyRequest{
		Action:   "swap",
		Mode:     TargetKernel,
		TargetID: "awg9",
		Endpoint: "162.159.193.1:2408",
		Filters:  &Filters{Protocol: ProtocolMasque},
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for swap kernel+filters.masque, got %v", err)
	}

	// swap mode=masque с пустым targetId должен возвращать ErrInvalidInput (HTTP 400).
	if _, err := svc.Apply(ctx, ApplyRequest{
		Action:   "swap",
		Mode:     TargetMasque,
		TargetID: " ",
		Endpoint: "162.159.198.1:443",
		Protocol: ProtocolMasque,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for empty targetId in masque swap, got %v", err)
	}
}

func TestMasqueManager_StartAllEnabledLaunchesSupervisorOnBootFailure(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 21}
	svc, _ := setupTestMasqueService(t, rt)

	acct, _, err := svc.enrollMasqueAccount(context.Background(), "")
	if err != nil {
		t.Fatal(err)
	}
	tun := MasqueTunnel{
		ID:        "masque-boot-1",
		Name:      "Boot Recover",
		Enabled:   true,
		OpkgIndex: 21,
		Iface:     "opkgtun21",
		NDMSName:  "OpkgTun21",
		NDMSDesc:  "Boot Recover",
		AddressV4: "172.16.0.2",
		Endpoint:  "162.159.198.1:443",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		Account:   *acct,
		CreatedAt: time.Now(),
	}
	if err := svc.d.Store.SaveMasqueTunnel(tun); err != nil {
		t.Fatal(err)
	}

	var mu sync.Mutex
	attempts := 0
	recovered := make(chan struct{})
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		mu.Lock()
		defer mu.Unlock()
		attempts++
		if attempts == 1 {
			return nil, errors.New("rci not ready on boot")
		}
		select {
		case <-recovered:
		default:
			close(recovered)
		}
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}
	svc.masque.sleepFn = func(ctx context.Context, _ time.Duration) error {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(10 * time.Millisecond):
			return nil
		}
	}

	svc.masque.StartAllEnabled(context.Background())

	select {
	case <-recovered:
	case <-time.After(10 * time.Second):
		t.Fatal("StartAllEnabled did not keep supervisor retrying after initial boot failure")
	}

	deadline := time.Now().Add(10 * time.Second)
	for {
		statuses := svc.masque.Statuses()
		if len(statuses) == 1 && statuses[0].Running {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("expected recovered tunnel Running=true, got %+v", statuses)
		}
		time.Sleep(10 * time.Millisecond)
	}
	_ = svc.masque.Stop(context.Background(), tun.ID)
}

func TestMasqueManager_ManualStartFailureRollsBackEnabled(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 22}
	svc, _ := setupTestMasqueService(t, rt)

	acct, _, err := svc.enrollMasqueAccount(context.Background(), "")
	if err != nil {
		t.Fatal(err)
	}
	tun := MasqueTunnel{
		ID:        "masque-stopped-1",
		Name:      "Stopped Tunnel",
		Enabled:   false,
		OpkgIndex: 22,
		Iface:     "opkgtun22",
		NDMSName:  "OpkgTun22",
		NDMSDesc:  "Stopped Tunnel",
		AddressV4: "172.16.0.2",
		Endpoint:  "162.159.198.1:443",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		Account:   *acct,
		CreatedAt: time.Now(),
	}
	if err := svc.d.Store.SaveMasqueTunnel(tun); err != nil {
		t.Fatal(err)
	}

	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return nil, errors.New("start failed")
	}
	var seenEnabledInCallback []bool
	svc.d.OnWatchChanged = func() {
		for _, st := range svc.masque.Statuses() {
			if st.ID == tun.ID {
				seenEnabledInCallback = append(seenEnabledInCallback, st.Enabled)
			}
		}
	}

	if err := svc.masque.Start(context.Background(), tun.ID); err == nil {
		t.Fatal("expected manual Start failure")
	}
	if len(seenEnabledInCallback) != 1 || seenEnabledInCallback[0] {
		t.Fatalf("expected OnWatchChanged to see rolled back Enabled=false, got %v", seenEnabledInCallback)
	}
	got, ok := svc.d.Store.GetMasqueTunnel(tun.ID)
	if !ok || got.Enabled {
		t.Fatalf("expected Enabled rolled back to false on manual Start failure, got %+v", got)
	}
	refs := svc.masque.TunnelRefs()
	if len(refs) != 1 || refs[0].Running {
		t.Fatalf("expected TunnelRefs Running=false after rolled back manual Start, got %+v", refs)
	}

	// Succeeding start sets StartedAt, and Stop clears StartedAt back to zero.
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error { return nil }
	if err := svc.masque.Start(context.Background(), tun.ID); err != nil {
		t.Fatalf("second Start failed: %v", err)
	}
	statuses := svc.masque.Statuses()
	if len(statuses) != 1 || !statuses[0].Running || statuses[0].StartedAt.IsZero() {
		t.Fatalf("expected Running=true with non-zero StartedAt, got %+v", statuses)
	}
	if err := svc.masque.Stop(context.Background(), tun.ID); err != nil {
		t.Fatalf("Stop failed: %v", err)
	}
	statusesAfterStop := svc.masque.Statuses()
	if len(statusesAfterStop) != 1 || statusesAfterStop[0].Running || !statusesAfterStop[0].StartedAt.IsZero() {
		t.Fatalf("expected stopped tunnel StartedAt cleared, got %+v", statusesAfterStop)
	}
}

func TestMasqueManager_StopAllDuringStartCleansRuntimeConfig(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 23}
	svc, dir := setupTestMasqueService(t, rt)

	acct, _, err := svc.enrollMasqueAccount(context.Background(), "")
	if err != nil {
		t.Fatal(err)
	}
	tun := MasqueTunnel{
		ID:        "masque-stoprace-1",
		Name:      "Stop Race",
		Enabled:   false,
		OpkgIndex: 23,
		Iface:     "opkgtun23",
		NDMSName:  "OpkgTun23",
		NDMSDesc:  "Stop Race",
		AddressV4: "172.16.0.2",
		Endpoint:  "162.159.198.1:443",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		Account:   *acct,
		CreatedAt: time.Now(),
	}
	if err := svc.d.Store.SaveMasqueTunnel(tun); err != nil {
		t.Fatal(err)
	}

	spawnStarted := make(chan struct{})
	releaseIface := make(chan struct{})
	proc := newFakeMasqueProc()
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		close(spawnStarted)
		return proc, nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		<-releaseIface
		return nil
	}

	startErr := make(chan error, 1)
	go func() {
		startErr <- svc.masque.Start(context.Background(), tun.ID)
	}()
	<-spawnStarted

	stopDone := make(chan struct{})
	go func() {
		svc.masque.StopAll()
		close(stopDone)
	}()
	// Ждём, пока StopAll выставит m.closed=true и упрётся в st.opMu, затем отпускаем ifaceWaitFn.
	closeDeadline := time.Now().Add(10 * time.Second)
	for {
		svc.masque.mu.Lock()
		isClosed := svc.masque.closed
		svc.masque.mu.Unlock()
		if isClosed {
			break
		}
		if time.Now().After(closeDeadline) {
			t.Fatal("StopAll did not mark manager closed in time")
		}
		time.Sleep(5 * time.Millisecond)
	}
	close(releaseIface)

	if err := <-startErr; err != nil {
		t.Fatalf("unexpected Start error: %v", err)
	}
	<-stopDone

	if entries, _ := os.ReadDir(filepath.Join(dir, "run", "usque")); len(entries) != 0 {
		t.Fatalf("expected run/usque cleaned on StopAll race, got %d files", len(entries))
	}
}

func TestMasqueManager_CreateFailureSkipsPrematureNotifyAndCleansState(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 24}
	svc, _ := setupTestMasqueService(t, rt)
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return nil, errors.New("boom")
	}

	var notifyCalls int
	svc.d.OnWatchChanged = func() {
		notifyCalls++
	}

	_, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "Fail Create",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "vk.com", Port: 443},
	})
	if err == nil {
		t.Fatal("expected Create failure")
	}
	if notifyCalls != 0 {
		t.Fatalf("expected 0 OnWatchChanged notifications on failed Create rollback, got %d", notifyCalls)
	}
	if got := svc.masque.Statuses(); len(got) != 0 {
		t.Fatalf("expected no persisted MASQUE tunnels after rollback, got %+v", got)
	}
	svc.masque.mu.Lock()
	procsLen := len(svc.masque.procs)
	svc.masque.mu.Unlock()
	if procsLen != 0 {
		t.Fatalf("expected procs map cleaned on Create rollback, got %d entries", procsLen)
	}
}

type masqueTestProber struct {
	fn func(string) (TraceResult, error)
}

func (p *masqueTestProber) Trace(_ context.Context, iface string) (TraceResult, error) {
	return p.fn(iface)
}

func TestService_ProbeMasqueTunnel(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 25}
	svc, _ := setupTestMasqueService(t, rt)
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}

	var probeIfaces []string
	var nextTrace TraceResult
	var nextErr error
	svc.d.Prober = &masqueTestProber{
		fn: func(iface string) (TraceResult, error) {
			probeIfaces = append(probeIfaces, iface)
			return nextTrace, nextErr
		},
	}

	if _, err := svc.ProbeMasqueTunnel(context.Background(), " "); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for empty id, got %v", err)
	}
	if _, err := svc.ProbeMasqueTunnel(context.Background(), "masque-missing"); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for unknown id, got %v", err)
	}

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "Probe Tunnel",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil {
		t.Fatalf("Create failed: %v", err)
	}

	// 1. Running tunnel with warp=on returns OK=true and trace metadata.
	nextTrace = TraceResult{Colo: "DME", Loc: "RU", Warp: "on", IP: "104.28.214.125", LatencyMs: 24}
	res, err := svc.ProbeMasqueTunnel(context.Background(), tun.ID)
	if err != nil {
		t.Fatalf("ProbeMasqueTunnel unexpected error: %v", err)
	}
	if !res.OK || res.LatencyMs != 24 || res.Colo != "DME" || res.Loc != "RU" || res.Warp != "on" || res.IP != "104.28.214.125" {
		t.Fatalf("unexpected probe result: %+v", res)
	}
	if len(probeIfaces) != 1 || probeIfaces[0] != tun.Iface {
		t.Fatalf("expected prober called with %q, got %v", tun.Iface, probeIfaces)
	}

	// 2. warp=plus is also valid.
	nextTrace = TraceResult{Colo: "HEL", Loc: "FI", Warp: "plus", IP: "104.28.1.2", LatencyMs: 31}
	res, err = svc.ProbeMasqueTunnel(context.Background(), tun.ID)
	if err != nil || !res.OK || res.Warp != "plus" {
		t.Fatalf("expected warp=plus to succeed, got res=%+v err=%v", res, err)
	}

	// 3. warp=off returns OK=false without failing handler.
	nextTrace = TraceResult{Colo: "DME", Loc: "RU", Warp: "off", IP: "95.79.1.1", LatencyMs: 12}
	res, err = svc.ProbeMasqueTunnel(context.Background(), tun.ID)
	if err != nil {
		t.Fatalf("ProbeMasqueTunnel returned unexpected error on warp=off: %v", err)
	}
	if res.OK || !strings.Contains(res.Error, "warp=off") {
		t.Fatalf("expected OK=false with warp=off error, got %+v", res)
	}

	// 4. Prober transport error returns OK=false, err=nil.
	nextErr = errors.New("trace timeout")
	res, err = svc.ProbeMasqueTunnel(context.Background(), tun.ID)
	if err != nil {
		t.Fatalf("ProbeMasqueTunnel returned unexpected error on trace failure: %v", err)
	}
	if res.OK || !strings.Contains(res.Error, "trace timeout") {
		t.Fatalf("expected OK=false with trace timeout, got %+v", res)
	}
	nextErr = nil

	// 5. Stopped tunnel returns OK=false and does not invoke Prober.
	if err := svc.masque.Stop(context.Background(), tun.ID); err != nil {
		t.Fatalf("Stop failed: %v", err)
	}
	callsBeforeStopProbe := len(probeIfaces)
	res, err = svc.ProbeMasqueTunnel(context.Background(), tun.ID)
	if err != nil {
		t.Fatalf("ProbeMasqueTunnel unexpected error when stopped: %v", err)
	}
	if res.OK || res.Error == "" || len(probeIfaces) != callsBeforeStopProbe {
		t.Fatalf("expected stopped probe to short-circuit, got res=%+v calls=%d", res, len(probeIfaces))
	}
}

type fakeViaTunnelOps struct {
	*fakeTunnels
	viaCalls []string
	swapErr  error
}

func (f *fakeViaTunnelOps) SwapEndpoint(ctx context.Context, m TargetMode, id, ep string, opts SwapOptions) error {
	if f.swapErr != nil {
		return f.swapErr
	}
	return f.fakeTunnels.SwapEndpoint(ctx, m, id, ep, opts)
}

func (f *fakeViaTunnelOps) SetVia(_ context.Context, mode TargetMode, id string, viaMode TargetMode, viaID string) error {
	f.viaCalls = append(f.viaCalls, string(mode)+":"+id+"->"+string(viaMode)+":"+viaID)
	f.mu.Lock()
	defer f.mu.Unlock()
	if r, ok := f.refs[key(mode, id)]; ok {
		r.ViaMode = viaMode
		r.ViaTunnelID = viaID
		if viaID == "" {
			r.ViaIface = ""
		} else if outer, ok := f.refs[key(viaMode, viaID)]; ok {
			r.ViaIface = outer.Iface
		}
	}
	return nil
}

func TestService_SetTunnelVia(t *testing.T) {
	st, err := NewStore(t.TempDir(), NewLocalCipher(t.TempDir()))
	if err != nil {
		t.Fatal(err)
	}
	ops := &fakeViaTunnelOps{fakeTunnels: &fakeTunnels{
		refs: map[string]*TunnelRef{
			key(TargetNative, "awg1"):       {Mode: TargetNative, ID: "awg1", Name: "Proton", Iface: "nwg1", IsWarp: true, Running: true},
			key(TargetSystem, "Wireguard7"): {Mode: TargetSystem, ID: "Wireguard7", Name: "Proton Sys", Iface: "nwg7", Running: true},
			key(TargetNative, "warpOuter"):  {Mode: TargetNative, ID: "warpOuter", Name: "WARP Outer", Iface: "nwg2", IsWarp: true, Running: true},
			key(TargetNative, "warpNested"): {Mode: TargetNative, ID: "warpNested", Name: "WARP Nested", Iface: "nwg3", IsWarp: true, ViaMode: TargetNative, ViaTunnelID: "warpOuter", ViaIface: "nwg2", Running: true},
		},
	}}
	svc := New(Deps{Store: st, Tunnels: ops})
	t.Cleanup(svc.Stop)

	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetNative, TargetID: " "}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for empty targetId, got %v", err)
	}
	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetKernel, TargetID: "awg1", ViaMode: TargetMasque, ViaID: "m1"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for kernel mode, got %v", err)
	}
	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetNative, TargetID: "awg1", ViaMode: TargetNative, ViaID: "awg1"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for self-cascade, got %v", err)
	}
	// Reject cascading through an already-cascaded outer tunnel (2-hop)
	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetNative, TargetID: "awg1", ViaMode: TargetNative, ViaID: "warpNested"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for 2-hop outer cascade, got %v", err)
	}
	// Reject routing an outer tunnel that already has a child cascading through it
	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetNative, TargetID: "warpOuter", ViaMode: TargetNative, ViaID: "awg1"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput when target already serves as cascade outer, got %v", err)
	}

	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetNative, TargetID: "awg1", ViaMode: TargetNative, ViaID: "warpOuter"}); err != nil {
		t.Fatalf("SetTunnelVia unexpected error: %v", err)
	}
	if len(ops.viaCalls) != 1 || ops.viaCalls[0] != "native:awg1->native:warpOuter" {
		t.Fatalf("unexpected SetVia calls: %v", ops.viaCalls)
	}

	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{Mode: TargetSystem, TargetID: "Wireguard7"}); err != nil {
		t.Fatalf("SetTunnelVia direct unexpected error: %v", err)
	}
	if len(ops.viaCalls) != 2 || ops.viaCalls[1] != "system:Wireguard7->:" {
		t.Fatalf("unexpected direct SetVia calls: %v", ops.viaCalls)
	}

	// Verify Apply swap rolls back SetVia if SwapEndpoint fails
	ops.swapErr = errors.New("swap boom")
	if _, err := svc.Apply(context.Background(), ApplyRequest{
		Action:   "swap",
		Endpoint: "162.159.193.10:2408",
		Mode:     TargetNative,
		TargetID: "awg1",
		Protocol: ProtocolAWG,
		SetVia:   true,
		ViaMode:  TargetNative,
		ViaID:    "",
	}); err == nil {
		t.Fatal("expected Apply swap to fail when SwapEndpoint returns error")
	}
	after, _ := ops.Get(context.Background(), TargetNative, "awg1")
	if after.ViaTunnelID != "warpOuter" || after.ViaMode != TargetNative {
		t.Fatalf("expected SetVia rolled back to warpOuter on SwapEndpoint failure, got %+v", after)
	}
	ops.swapErr = nil

	// Verify Apply swap with SetVia + EnableAutopilot switches ProfileModeSingle -> ProfileModeMulti
	cfg := st.Config()
	cfg.ProfileMode = ProfileModeSingle
	cfg.Profiles = []Profile{{ID: "p-outer", Name: "Outer", Enabled: true, TargetMode: TargetNative, TargetID: "warpOuter", Filters: DefaultFilters()}}
	if _, err := svc.SaveConfig(context.Background(), cfg); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.Apply(context.Background(), ApplyRequest{
		Action:          "swap",
		Endpoint:        "162.159.193.11:2408",
		Mode:            TargetNative,
		TargetID:        "awg1",
		Protocol:        ProtocolAWG,
		SetVia:          true,
		ViaMode:         TargetNative,
		ViaID:           "warpOuter",
		EnableAutopilot: true,
	}); err != nil {
		t.Fatalf("Apply swap with autopilot failed: %v", err)
	}
	if gotMode := st.Config().ProfileMode; gotMode != ProfileModeMulti {
		t.Fatalf("expected ProfileModeMulti when swapping cascaded tunnel with autopilot, got %s", gotMode)
	}
}

func TestMasqueManager_CreateAutoPickAndExplicitIPv4(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 20}
	svc, _ := setupTestMasqueService(t, rt)
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}

	// Simulate existing WARP tunnel holding 172.16.0.2 and a stopped MASQUE tunnel holding 172.16.0.3.
	if err := svc.d.Store.SaveMasqueTunnel(MasqueTunnel{
		ID:        "masque-stopped",
		Name:      "MASQUE Stopped",
		Enabled:   false,
		OpkgIndex: 19,
		Iface:     "opkgtun19",
		NDMSName:  "OpkgTun19",
		AddressV4: "172.16.0.3",
		Endpoint:  "162.159.198.1:443",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: "vk.com", Port: 443},
	}); err != nil {
		t.Fatal(err)
	}
	svc.d.Tunnels = &fakeTunnels{
		refs: map[string]*TunnelRef{
			key(TargetKernel, "awg11"): {Mode: TargetKernel, ID: "awg11", Name: "WARP HEL", Iface: "opkgtun11", AddressV4: "172.16.0.2", IsWarp: true, Running: true},
		},
	}

	// 1. State().UsedIPv4 must include stopped MASQUE tunnel address 172.16.0.3.
	state := svc.State()
	if !slices.Contains(state.UsedIPv4, "172.16.0.3") {
		t.Fatalf("expected State().UsedIPv4 to contain stopped MASQUE IP 172.16.0.3, got %v", state.UsedIPv4)
	}

	// 2. Empty AddressV4 auto-picks 172.16.0.4 (skipping 172.16.0.2 and stopped 172.16.0.3).
	tunAuto, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:   "MASQUE Auto",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil {
		t.Fatalf("Create auto failed: %v", err)
	}
	if tunAuto.AddressV4 != "172.16.0.4" {
		t.Fatalf("expected auto-picked 172.16.0.4, got %q", tunAuto.AddressV4)
	}

	// 3. Explicit CIDR AddressV4 is normalized to bare IPv4 host.
	tunExp, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:      "MASQUE Explicit",
		AddressV4: "172.16.0.15/32",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: "vk.com", Port: 443},
	})
	if err != nil {
		t.Fatalf("Create explicit failed: %v", err)
	}
	if tunExp.AddressV4 != "172.16.0.15" {
		t.Fatalf("expected normalized explicit 172.16.0.15, got %q", tunExp.AddressV4)
	}

	// 4. Loopback / invalid AddressV4 is rejected.
	if _, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:      "MASQUE Bad IP",
		AddressV4: "127.0.0.1",
		Masque:    MasqueParams{Transport: MasqueTransportHTTP3, SNI: "vk.com", Port: 443},
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for loopback IP, got %v", err)
	}
}

func TestMasqueValidationPortSyncAndDeleteCleanup(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 25}
	svc, _ := setupTestMasqueService(t, rt)
	st := svc.d.Store
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error {
		return nil
	}

	// 1. Apply and SaveConfig reject ProtonVPN + MASQUE combinations.
	if _, err := svc.Apply(context.Background(), ApplyRequest{
		Action:   "create",
		Provider: ProviderProton,
		Mode:     TargetMasque,
		Endpoint: "162.159.198.1:443",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for ProviderProton + TargetMasque Apply, got %v", err)
	}
	cfg := st.Config()
	cfg.Profiles = []Profile{{
		ID:         "p-bad",
		Name:       "Bad Proton MASQUE",
		Provider:   ProviderProton,
		TargetMode: TargetMasque,
		TargetID:   "masque-1",
		Filters:    DefaultFilters(),
	}}
	if _, err := svc.SaveConfig(context.Background(), cfg); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for ProviderProton + TargetMasque SaveConfig, got %v", err)
	}

	// 2. Apply swap with SetVia rejects outer-endpoint IP collision.
	svc.d.Tunnels = &fakeViaTunnelOps{fakeTunnels: &fakeTunnels{
		refs: map[string]*TunnelRef{
			key(TargetNative, "outer1"): {Mode: TargetNative, ID: "outer1", Name: "Outer", Iface: "nwg1", Endpoint: "162.159.192.9:2408", IsWarp: true, Running: true},
			key(TargetNative, "inner1"): {Mode: TargetNative, ID: "inner1", Name: "Inner", Iface: "nwg2", Endpoint: "162.159.193.1:2408", IsWarp: true, Running: true},
		},
	}}
	if _, err := svc.Apply(context.Background(), ApplyRequest{
		Action:   "swap",
		Mode:     TargetNative,
		TargetID: "inner1",
		Endpoint: "162.159.192.9:500",
		Protocol: ProtocolAWG,
		SetVia:   true,
		ViaMode:  TargetNative,
		ViaID:    "outer1",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for outer endpoint IP collision on swap+SetVia, got %v", err)
	}

	// 3. Explicit endpoint port is inherited when Masque.Port == 0, synced on Swap, and Delete removes m.procs entry.
	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:     "MASQUE Custom Port",
		Endpoint: "162.159.198.2:8443",
		Masque:   MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	})
	if err != nil {
		t.Fatalf("Create custom port failed: %v", err)
	}
	if tun.Masque.Port != 8443 || tun.Endpoint != "162.159.198.2:8443" {
		t.Fatalf("expected port 8443 synced on Create, got endpoint=%q port=%d", tun.Endpoint, tun.Masque.Port)
	}
	if err := svc.masque.Swap(context.Background(), tun.ID, "162.159.198.3:9443", MasqueParams{Transport: MasqueTransportHTTP2, SNI: "vk.com"}); err != nil {
		t.Fatalf("Swap custom port failed: %v", err)
	}
	swapped, ok := st.GetMasqueTunnel(tun.ID)
	if !ok || swapped.Masque.Port != 9443 || swapped.Endpoint != "162.159.198.3:9443" {
		t.Fatalf("expected port 9443 synced on Swap, got %+v", swapped)
	}
	if err := svc.masque.Delete(context.Background(), tun.ID); err != nil {
		t.Fatalf("Delete failed: %v", err)
	}
	svc.masque.mu.Lock()
	_, leaked := svc.masque.procs[tun.ID]
	svc.masque.mu.Unlock()
	if leaked {
		t.Fatalf("expected m.procs[%q] removed on Delete", tun.ID)
	}

	// 4. IPv6 endpoints are rejected in Create and Swap.
	if _, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:     "MASQUE IPv6",
		Endpoint: "[2606:4700:103::1]:443",
		Masque:   MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for IPv6 Create endpoint, got %v", err)
	}

	// 5. Delete failure on DeleteNDMS clears Enabled and records LastError in status.
	tunDel, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name:     "MASQUE DelFail",
		Endpoint: "162.159.198.4:443",
		Masque:   MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"},
	})
	if err != nil {
		t.Fatalf("Create DelFail failed: %v", err)
	}
	if err := svc.masque.Swap(context.Background(), tunDel.ID, "[2606:4700:103::1]:443", MasqueParams{Transport: MasqueTransportHTTP3, SNI: "vk.com"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for IPv6 Swap endpoint, got %v", err)
	}
	rt.failDelete = errors.New("ndms rci down")
	if err := svc.masque.Delete(context.Background(), tunDel.ID); err == nil {
		t.Fatal("expected Delete error when DeleteNDMS fails")
	}
	rt.failDelete = nil
	if cur, ok := st.GetMasqueTunnel(tunDel.ID); !ok || cur.Enabled {
		t.Fatalf("expected Enabled=false persisted after DeleteNDMS failure, got %+v", cur)
	}
	statuses := svc.masque.Statuses()
	foundErr := false
	for _, s := range statuses {
		if s.ID == tunDel.ID && !s.Running && !s.Enabled && strings.Contains(s.LastError, "ndms rci down") {
			foundErr = true
		}
	}
	if !foundErr {
		t.Fatalf("expected status to record stopped state and DeleteNDMS error, got %+v", statuses)
	}

	// 6. Stop() clears previous LastError.
	if err := svc.masque.Stop(context.Background(), tunDel.ID); err != nil {
		t.Fatalf("Stop failed: %v", err)
	}
	for _, s := range svc.masque.Statuses() {
		if s.ID == tunDel.ID && s.LastError != "" {
			t.Fatalf("expected Stop() to clear LastError, got %q", s.LastError)
		}
	}

	// 7. Rename rolls back RenameNDMS if SaveMasqueTunnel fails.
	st.Frozen = func() bool { return true }
	if err := svc.masque.Rename(context.Background(), tunDel.ID, "WARP MASQUE HEL"); !errors.Is(err, ErrFrozen) {
		t.Fatalf("expected ErrFrozen on frozen Rename, got %v", err)
	}
	st.Frozen = nil
	calls := rt.snapshotCalls()
	wantRollback := "rename:" + tunDel.NDMSName + ":MASQUE DelFail"
	if len(calls) == 0 || calls[len(calls)-1] != wantRollback {
		t.Fatalf("expected RenameNDMS rollback %q, got calls=%v", wantRollback, calls)
	}

	// 8. DeriveWarpTunnelName supports WARP MASQUE auto-rename patterns.
	for _, tc := range []struct {
		cur, colo, want string
		ok              bool
	}{
		{"WARP MASQUE", "HEL", "WARP MASQUE HEL", true},
		{"WARP MASQUE DME", "HEL", "WARP MASQUE HEL", true},
		{"WARP MASQUE DME 2", "ARN", "WARP MASQUE ARN 2", true},
		{"WARP MASQUE HEL", "HEL", "WARP MASQUE HEL", false},
		{"My Custom MASQUE DME", "HEL", "", false},
	} {
		got, ok := DeriveWarpTunnelName(tc.cur, tc.colo)
		if ok != tc.ok || got != tc.want {
			t.Fatalf("DeriveWarpTunnelName(%q, %q) = (%q, %v), want (%q, %v)", tc.cur, tc.colo, got, ok, tc.want, tc.ok)
		}
	}

	// 9. Runtime config path lives under <dataDir>/run/usque (skipped by backups).
	cfgPath := svc.masque.runtimeConfigPath("masque-test")
	wantDir := filepath.Join(st.DataDir(), "run", "usque")
	if filepath.Dir(cfgPath) != wantDir {
		t.Fatalf("expected runtimeConfigPath under %q, got %q", wantDir, cfgPath)
	}

	// 10. Nonexistent tunnel IDs do not leak entries in m.procs.
	const ghostID = "masque-does-not-exist"
	_ = svc.masque.Start(context.Background(), ghostID)
	_ = svc.masque.Stop(context.Background(), ghostID)
	_ = svc.masque.Delete(context.Background(), ghostID)
	_ = svc.masque.Swap(context.Background(), ghostID, "162.159.198.1:443", MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"})
	_ = svc.masque.Rename(context.Background(), ghostID, "Ghost")
	svc.masque.mu.Lock()
	_, ghostLeaked := svc.masque.procs[ghostID]
	svc.masque.mu.Unlock()
	if ghostLeaked {
		t.Fatalf("expected nonexistent ID %q not to leak in m.procs", ghostID)
	}

	// 11. Apply create with mode=masque rejects cascade viaId/viaMode.
	if _, err := svc.Apply(context.Background(), ApplyRequest{
		Action:   "create",
		Mode:     TargetMasque,
		Endpoint: "162.159.198.1:443",
		ViaMode:  TargetNative,
		ViaID:    "outer1",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for cascaded MASQUE create, got %v", err)
	}

	// 12. Apply create/swap with nil req.Masque preserves explicit non-default port, and mixed-case SNI is lowercased.
	resCreate, err := svc.Apply(context.Background(), ApplyRequest{
		Action:   "create",
		Mode:     TargetMasque,
		Name:     "WARP MASQUE Port",
		Endpoint: "162.159.198.5:2408",
	})
	if err != nil {
		t.Fatalf("Apply create MASQUE custom port failed: %v", err)
	}
	if resCreate.Tunnel == nil || resCreate.Tunnel.Endpoint != "162.159.198.5:2408" || resCreate.Tunnel.Masque == nil || resCreate.Tunnel.Masque.Port != 2408 {
		t.Fatalf("expected port 2408 preserved on Apply create, got %+v", resCreate.Tunnel)
	}
	resSwap, err := svc.Apply(context.Background(), ApplyRequest{
		Action:   "swap",
		Mode:     TargetMasque,
		TargetID: resCreate.Tunnel.ID,
		Endpoint: "162.159.198.6:8443",
	})
	if err != nil {
		t.Fatalf("Apply swap MASQUE custom port failed: %v", err)
	}
	if resSwap.Tunnel == nil || resSwap.Tunnel.Endpoint != "162.159.198.6:8443" || resSwap.Tunnel.Masque == nil || resSwap.Tunnel.Masque.Port != 8443 {
		t.Fatalf("expected port 8443 preserved on Apply swap, got %+v", resSwap.Tunnel)
	}
	normMixed, err := normalizeMasqueParams(MasqueParams{Transport: MasqueTransportHTTP3, SNI: "Yandex.RU", Port: 443})
	if err != nil || normMixed.SNI != "yandex.ru" {
		t.Fatalf("expected lowercased SNI yandex.ru, got %+v err=%v", normMixed, err)
	}

	// 13. Direct SetTunnelVia rejects cascading onto an outer tunnel with the same endpoint IP.
	svc.d.Tunnels = &fakeViaTunnelOps{fakeTunnels: &fakeTunnels{
		refs: map[string]*TunnelRef{
			key(TargetNative, "outerSame"): {Mode: TargetNative, ID: "outerSame", Name: "Outer", Iface: "nwg1", Endpoint: "162.159.192.9:2408", IsWarp: true, Running: true},
			key(TargetNative, "innerSame"): {Mode: TargetNative, ID: "innerSame", Name: "Inner", Iface: "nwg2", Endpoint: "162.159.192.9:500", IsWarp: true, Running: true},
		},
	}}
	if _, err := svc.SetTunnelVia(context.Background(), SetTunnelViaRequest{
		Mode:     TargetNative,
		TargetID: "innerSame",
		ViaMode:  TargetNative,
		ViaID:    "outerSame",
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for same-endpoint IP in SetTunnelVia, got %v", err)
	}
}

func TestMasqueManager_SuperviseSkipsNDMSAndPreservesBackoffOnFastCrash(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 30}
	svc, _ := setupTestMasqueService(t, rt)

	var clockMu sync.Mutex
	now := time.Date(2026, 12, 15, 12, 0, 0, 0, time.UTC)
	svc.d.Now = func() time.Time {
		clockMu.Lock()
		defer clockMu.Unlock()
		return now
	}
	advance := func(d time.Duration) {
		clockMu.Lock()
		now = now.Add(d)
		clockMu.Unlock()
	}

	spawnCh := make(chan *fakeMasqueProc, 10)
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		p := newFakeMasqueProc()
		spawnCh <- p
		return p, nil
	}
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error { return nil }

	sleepWaits := make(chan time.Duration, 10)
	sleepGate := make(chan struct{}, 10)
	svc.masque.sleepFn = func(ctx context.Context, d time.Duration) error {
		sleepWaits <- d
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-sleepGate:
			return nil
		}
	}

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name: "WARP MASQUE Backoff", Endpoint: "162.159.198.1:443",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}
	p0 := <-spawnCh

	// Fast crash #1 (after 1s < masqueStableUptime): expects backoff[0] = 2s, NO NDMS Ensure/Configure on restart!
	advance(1 * time.Second)
	p0.Stop(0)
	if w := <-sleepWaits; w != masqueRestartBackoff[0] {
		t.Fatalf("crash #1 backoff = %v, want %v", w, masqueRestartBackoff[0])
	}
	beforeRestartCalls := len(rt.snapshotCalls())
	sleepGate <- struct{}{}
	p1 := <-spawnCh

	restartCalls := rt.snapshotCalls()[beforeRestartCalls:]
	for _, c := range restartCalls {
		if strings.HasPrefix(c, "ensure:") || strings.HasPrefix(c, "configure:") {
			t.Fatalf("supervise restart must not mutate NDMS, got call %q (%v)", c, restartCalls)
		}
	}
	if !slices.Contains(restartCalls, "kernel:"+tun.Iface+":"+tun.AddressV4) {
		t.Fatalf("expected ApplyKernelIface on supervise restart, got %v", restartCalls)
	}

	// Fast crash #2 (after 2s < masqueStableUptime): backoff MUST advance to backoff[1] = 5s (not reset to 2s!).
	advance(2 * time.Second)
	p1.Stop(0)
	if w := <-sleepWaits; w != masqueRestartBackoff[1] {
		t.Fatalf("crash #2 backoff = %v, want %v", w, masqueRestartBackoff[1])
	}
	sleepGate <- struct{}{}
	p2 := <-spawnCh

	// Fast crash #3 (after 2s < masqueStableUptime): backoff advances to backoff[2] = 15s.
	advance(2 * time.Second)
	p2.Stop(0)
	if w := <-sleepWaits; w != masqueRestartBackoff[2] {
		t.Fatalf("crash #3 backoff = %v, want %v", w, masqueRestartBackoff[2])
	}
	sleepGate <- struct{}{}
	p3 := <-spawnCh

	// Stable run (>= masqueStableUptime) followed by crash resets backoff back to backoff[0] = 2s.
	advance(masqueStableUptime + 5*time.Second)
	p3.Stop(0)
	if w := <-sleepWaits; w != masqueRestartBackoff[0] {
		t.Fatalf("post-stable crash backoff = %v, want reset to %v", w, masqueRestartBackoff[0])
	}
}

func TestMasqueManager_DefaultRouteCreateToggleAndPreStartCheck(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 31}
	svc, _ := setupTestMasqueService(t, rt)
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) { return newFakeMasqueProc(), nil }
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error { return nil }

	var preCalls []string
	svc.masque.preStartFn = func(_ context.Context, id, iface, _ string) error {
		preCalls = append(preCalls, id+":"+iface)
		rt.record("prestart:" + iface)
		return nil
	}

	defFalse := false
	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name: "WARP MASQUE NoDef", Endpoint: "162.159.198.1:443",
		Masque:       MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		DefaultRoute: &defFalse,
	})
	if err != nil {
		t.Fatalf("Create defaultRoute=false: %v", err)
	}
	if tun.DefaultRoute {
		t.Fatal("expected tun.DefaultRoute=false")
	}
	calls := rt.snapshotCalls()
	preIdx := slices.Index(calls, "prestart:opkgtun31")
	ensureIdx := slices.Index(calls, "ensure:OpkgTun31:opkgtun31")
	cfgIdx := slices.Index(calls, "configure:OpkgTun31:opkgtun31:172.16.0.2:def=false")
	if preIdx < 0 || ensureIdx < 0 || cfgIdx < 0 || !(preIdx < ensureIdx && ensureIdx < cfgIdx) {
		t.Fatalf("expected prestart -> ensure -> configure(def=false), got %v", calls)
	}

	// Toggle DefaultRoute -> true
	st, err := svc.SetMasqueDefaultRoute(context.Background(), tun.ID, true)
	if err != nil {
		t.Fatalf("SetMasqueDefaultRoute(true): %v", err)
	}
	if st == nil || !st.DefaultRoute {
		t.Fatalf("expected DefaultRoute=true after toggle, got %+v", st)
	}
	if !slices.Contains(rt.snapshotCalls(), "default-route:OpkgTun31:true") {
		t.Fatalf("expected SetDefaultRouteNDMS(true), got %v", rt.snapshotCalls())
	}

	// PreStart error (e.g. lingering kernel device) must abort Start BEFORE EnsureNDMS or spawn.
	if err := svc.masque.Stop(context.Background(), tun.ID); err != nil {
		t.Fatal(err)
	}
	spawned := false
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		spawned = true
		return newFakeMasqueProc(), nil
	}
	svc.masque.preStartFn = func(context.Context, string, string, string) error {
		return errors.New("интерфейс opkgtun31 уже существует")
	}
	if err := svc.masque.Start(context.Background(), tun.ID); err == nil {
		t.Fatal("expected Start to fail when preStartFn reports lingering device")
	}
	if spawned {
		t.Fatal("usque must not be spawned when preStartFn fails")
	}
}

func TestMasqueManager_DeleteRefCheckerBlocksBeforeStopOrNDMS(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 32}
	svc, _ := setupTestMasqueService(t, rt)
	proc := newFakeMasqueProc()
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) { return proc, nil }
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error { return nil }

	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name: "WARP MASQUE Ref", Endpoint: "162.159.198.1:443",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil {
		t.Fatal(err)
	}

	refErr := errors.New("referenced by cascade")
	svc.d.MasqueRefChecker = func(_ context.Context, got MasqueTunnel) error {
		if got.ID != tun.ID || got.NDMSName != "OpkgTun32" {
			t.Errorf("unexpected tunnel in MasqueRefChecker: %+v", got)
		}
		return refErr
	}
	if err := svc.masque.Delete(context.Background(), tun.ID); !errors.Is(err, refErr) {
		t.Fatalf("expected refErr, got %v", err)
	}
	// Process must still be running, DeleteNDMS must NOT have been called, and store entry must stay intact.
	select {
	case <-proc.Done():
		t.Fatal("process was stopped despite MasqueRefChecker refusal")
	default:
	}
	if slices.Contains(rt.snapshotCalls(), "delete:OpkgTun32") {
		t.Fatalf("DeleteNDMS called despite refusal: %v", rt.snapshotCalls())
	}
	if _, ok := svc.d.Store.GetMasqueTunnel(tun.ID); !ok {
		t.Fatal("tunnel removed from store despite refusal")
	}
}

func TestMasqueManager_UnreadableTunnelLifecycle(t *testing.T) {
	dir1 := t.TempDir()
	st1, err := NewStore(dir1, NewLocalCipher(dir1))
	if err != nil {
		t.Fatal(err)
	}
	if err := st1.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-badkey", Name: "WARP MASQUE OLD", Enabled: true, DefaultRoute: true,
		OpkgIndex: 33, Iface: "opkgtun33", NDMSName: "OpkgTun33", NDMSDesc: "WARP MASQUE OLD",
		AddressV4: "172.16.0.5", Endpoint: "162.159.198.1:443",
		Masque:  MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		Account: MasqueAccount{ID: "reg-1", Token: "t1", PrivateKey: "pk1", EndpointPubKey: "pub1"},
	}); err != nil {
		t.Fatal(err)
	}
	dir2 := t.TempDir()
	raw, _ := os.ReadFile(filepath.Join(dir1, FileName))
	if err := os.WriteFile(filepath.Join(dir2, FileName), raw, 0o600); err != nil {
		t.Fatal(err)
	}
	st2, err := NewStore(dir2, NewLocalCipher(dir2))
	if err != nil {
		t.Fatal(err)
	}

	rt := &fakeMasqueRuntime{supported: true, nextIdx: 34}
	svc := New(Deps{Store: st2, MasqueRuntime: rt})
	t.Cleanup(svc.Stop)
	spawned := false
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		spawned = true
		return newFakeMasqueProc(), nil
	}
	svc.masque.preStartFn = func(context.Context, string, string, string) error { return nil }

	// StartAllEnabled must skip unreadable tunnels.
	svc.masque.StartAllEnabled(context.Background())
	if spawned {
		t.Fatal("StartAllEnabled must not spawn unreadable tunnel")
	}
	// Statuses exposes unreadable tunnel; TunnelRefs hides it from autopilot.
	statuses := svc.masque.Statuses()
	if len(statuses) != 1 || !statuses[0].Unreadable || statuses[0].Enabled || statuses[0].OpkgIndex != 33 {
		t.Fatalf("unexpected statuses for unreadable tunnel: %+v", statuses)
	}
	if refs := svc.masque.TunnelRefs(); len(refs) != 0 {
		t.Fatalf("expected unreadable tunnel hidden from TunnelRefs, got %+v", refs)
	}
	// Start / Swap / Rename / SetDefaultRoute must reject unreadable tunnel.
	if err := svc.masque.Start(context.Background(), "masque-badkey"); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput on Start unreadable, got %v", err)
	}
	if err := svc.masque.Swap(context.Background(), "masque-badkey", "162.159.198.1:443", MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput on Swap unreadable, got %v", err)
	}
	if err := svc.masque.Rename(context.Background(), "masque-badkey", "New"); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput on Rename unreadable, got %v", err)
	}
	if err := svc.masque.SetDefaultRoute(context.Background(), "masque-badkey", false); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput on SetDefaultRoute unreadable, got %v", err)
	}
	// Delete MUST succeed, removing NDMS record and store entry.
	if err := svc.masque.Delete(context.Background(), "masque-badkey"); err != nil {
		t.Fatalf("Delete unreadable failed: %v", err)
	}
	if !slices.Contains(rt.snapshotCalls(), "delete:OpkgTun33") {
		t.Fatalf("expected DeleteNDMS(OpkgTun33), got %v", rt.snapshotCalls())
	}
	if len(st2.MasqueTunnels()) != 0 {
		t.Fatal("expected unreadable tunnel removed from store")
	}
}

func TestMasqueManager_DeregistersDedicatedAccountOnCreateFailureAndDelete(t *testing.T) {
	const pemPub = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE1234567890abcdef\n-----END PUBLIC KEY-----"
	var mu sync.Mutex
	var deletedIDs []string
	nextReg := 0
	apiSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.ReadAll(r.Body)
		mu.Lock()
		defer mu.Unlock()
		switch r.Method {
		case http.MethodPost:
			nextReg++
			id := fmt.Sprintf("11111111-2222-3333-4444-%012d", nextReg)
			_ = json.NewEncoder(w).Encode(map[string]any{"id": id, "token": "tok-" + id})
		case http.MethodPatch:
			id := strings.TrimPrefix(r.URL.Path, "/v0a4471/reg/")
			_ = json.NewEncoder(w).Encode(map[string]any{
				"id": id,
				"config": map[string]any{
					"peers":     []any{map[string]any{"public_key": pemPub, "endpoint": map[string]any{"v4": "162.159.198.1:0"}}},
					"interface": map[string]any{"addresses": map[string]any{"v4": "172.16.0.2"}},
				},
			})
		case http.MethodDelete:
			if !strings.HasPrefix(r.Header.Get("Authorization"), "Bearer ") {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			deletedIDs = append(deletedIDs, strings.TrimPrefix(r.URL.Path, "/v0a4471/reg/"))
			w.WriteHeader(http.StatusNoContent)
		}
	}))
	t.Cleanup(apiSrv.Close)

	prevBase, prevAlt := cfAPIBase, cfAPIBaseAlt
	cfAPIBase, cfAPIBaseAlt = apiSrv.URL+"/v0a4005", ""
	t.Cleanup(func() { cfAPIBase, cfAPIBaseAlt = prevBase, prevAlt })

	dir := t.TempDir()
	st, err := NewStore(dir, NewLocalCipher(dir))
	if err != nil {
		t.Fatal(err)
	}
	usqueBin := filepath.Join(dir, "usque")
	_ = os.WriteFile(usqueBin, []byte("#!/bin/sh\n"), 0o755)

	rt := &fakeMasqueRuntime{supported: true, nextIdx: 35, failConfig: errors.New("ndms fail")}
	svc := New(Deps{
		Store:         st,
		MasqueRuntime: rt,
		HTTP:          func(string) (*http.Client, error) { return apiSrv.Client(), nil },
	})
	svc.usque.candidates = []string{usqueBin}
	svc.usque.installPath = usqueBin
	svc.usque.versionFn = func(context.Context, string) string { return "usque 4.2.1" }
	svc.masque.preStartFn = func(context.Context, string, string, string) error { return nil }
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) { return newFakeMasqueProc(), nil }
	svc.masque.ifaceWaitFn = func(context.Context, string, masqueProcessHandle) error { return nil }
	t.Cleanup(svc.Stop)

	// 1. Failed Create must deregister newly enrolled device.
	if _, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name: "Fail", Endpoint: "162.159.198.1:443",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	}); err == nil {
		t.Fatal("expected Create to fail")
	}
	mu.Lock()
	gotAfterFail := slices.Clone(deletedIDs)
	mu.Unlock()
	if len(gotAfterFail) != 1 || gotAfterFail[0] != "11111111-2222-3333-4444-000000000001" {
		t.Fatalf("expected failed Create to deregister device 1, got %v", gotAfterFail)
	}

	// 2. Successful Create + Delete of dedicated account deregisters device 2.
	rt.failConfig = nil
	tun, _, _, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name: "OK", Endpoint: "162.159.198.1:443",
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil {
		t.Fatalf("Create ok: %v", err)
	}
	if err := svc.masque.Delete(context.Background(), tun.ID); err != nil {
		t.Fatalf("Delete ok: %v", err)
	}
	mu.Lock()
	gotAfterDel := slices.Clone(deletedIDs)
	mu.Unlock()
	if len(gotAfterDel) != 2 || gotAfterDel[1] != "11111111-2222-3333-4444-000000000002" {
		t.Fatalf("expected Delete to deregister dedicated device 2, got %v", gotAfterDel)
	}

	// 3. Reused primary MasqueAccount must NOT be deregistered on Delete.
	if err := st.SaveMasqueAccount(&MasqueAccount{
		ID: "11111111-2222-3333-4444-999999999999", Token: "tok-primary",
		PrivateKey: "priv", EndpointPubKey: pemPub, AddressV4: "172.16.0.2",
	}); err != nil {
		t.Fatal(err)
	}
	tunReused, _, reused, err := svc.masque.Create(context.Background(), MasqueCreateRequest{
		Name: "Reused", Endpoint: "162.159.198.1:443", ReuseAccount: true,
		Masque: MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	})
	if err != nil || !reused {
		t.Fatalf("Create reused: err=%v reused=%v", err, reused)
	}
	if err := svc.masque.Delete(context.Background(), tunReused.ID); err != nil {
		t.Fatalf("Delete reused: %v", err)
	}
	mu.Lock()
	gotAfterReused := slices.Clone(deletedIDs)
	mu.Unlock()
	if len(gotAfterReused) != 2 {
		t.Fatalf("shared primary MasqueAccount must NOT be deregistered, got %v", gotAfterReused)
	}
}

func TestMasqueCleaner_StopsProcessesDeletesNDMSAndRemovesFiles(t *testing.T) {
	dir1 := t.TempDir()
	st1, err := NewStore(dir1, NewLocalCipher(dir1))
	if err != nil {
		t.Fatal(err)
	}
	if err := st1.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-unr", Name: "WARP MASQUE UNR", OpkgIndex: 10,
		Iface: "opkgtun10", NDMSName: "OpkgTun10", NDMSDesc: "WARP MASQUE UNR",
		Account: MasqueAccount{ID: "r1", Token: "t1", PrivateKey: "p1", EndpointPubKey: "pub1"},
	}); err != nil {
		t.Fatal(err)
	}
	// Reload in dir2 with a different key so masque-unr is unreadable, plus add a readable tunnel.
	dir2 := t.TempDir()
	raw, _ := os.ReadFile(filepath.Join(dir1, FileName))
	if err := os.WriteFile(filepath.Join(dir2, FileName), raw, 0o600); err != nil {
		t.Fatal(err)
	}
	st2, err := NewStore(dir2, NewLocalCipher(dir2))
	if err != nil {
		t.Fatal(err)
	}
	if err := st2.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-ok", Name: "WARP MASQUE OK", OpkgIndex: 11,
		Iface: "opkgtun11", NDMSName: "OpkgTun11", NDMSDesc: "WARP MASQUE OK",
		Account: MasqueAccount{ID: "r2", Token: "t2", PrivateKey: "p2", EndpointPubKey: "pub2"},
	}); err != nil {
		t.Fatal(err)
	}

	runtimeDir := filepath.Join(dir2, "run", "usque")
	if err := os.MkdirAll(runtimeDir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(runtimeDir, "masque-ok.pid"), []byte("4242\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	usqueBin := filepath.Join(dir2, "usque-bin")
	if err := os.WriteFile(usqueBin, []byte("bin"), 0o755); err != nil {
		t.Fatal(err)
	}

	rt := &fakeMasqueRuntime{supported: true}
	cleaner := NewMasqueCleaner(dir2, st2, rt, usqueBin)
	cleaner.verifyPIDFn = func(pid int, iface, _ string) bool { return pid == 4242 && iface == "opkgtun11" }
	cleaner.findOrphansFn = func(iface, _, _ string) []int {
		if iface == "opkgtun10" {
			return []int{5151}
		}
		return nil
	}
	var killed []int
	cleaner.killPIDsFn = func(_ context.Context, pids []int) { killed = append(killed, pids...) }

	if err := cleaner.Cleanup(context.Background()); err != nil {
		t.Fatalf("Cleanup failed: %v", err)
	}
	if !slices.Contains(killed, 4242) || !slices.Contains(killed, 5151) {
		t.Fatalf("expected both PIDs killed, got %v", killed)
	}
	calls := rt.snapshotCalls()
	if !slices.Contains(calls, "delete:OpkgTun10") || !slices.Contains(calls, "delete:OpkgTun11") {
		t.Fatalf("expected DeleteNDMS for both unreadable and readable tunnels, got %v", calls)
	}
	if _, err := os.Stat(runtimeDir); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("expected runtime dir removed, err=%v", err)
	}
	if _, err := os.Stat(usqueBin); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("expected usque binary removed, err=%v", err)
	}
	if rem := st2.MasqueTunnels(); len(rem) != 0 {
		t.Fatalf("expected all cleaned MASQUE tunnels removed from store, got %+v", rem)
	}
	// Reload from disk to confirm warpscout.json no longer carries ghost tunnels.
	st2Reloaded, err := NewStore(dir2, NewLocalCipher(dir2))
	if err != nil {
		t.Fatal(err)
	}
	if rem := st2Reloaded.MasqueTunnels(); len(rem) != 0 {
		t.Fatalf("expected reloaded store to have 0 MASQUE tunnels, got %+v", rem)
	}

	// If DeleteNDMS fails, tunnel entry must stay in store so a retry of --cleanup can remove OpkgTunN.
	dir3 := t.TempDir()
	st3, err := NewStore(dir3, NewLocalCipher(dir3))
	if err != nil {
		t.Fatal(err)
	}
	if err := st3.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-retry", Name: "WARP MASQUE RETRY", OpkgIndex: 12,
		Iface: "opkgtun12", NDMSName: "OpkgTun12", NDMSDesc: "WARP MASQUE RETRY",
		Account: MasqueAccount{ID: "r3", Token: "t3", PrivateKey: "p3", EndpointPubKey: "pub3"},
	}); err != nil {
		t.Fatal(err)
	}
	rtFail := &fakeMasqueRuntime{supported: true, failDelete: errors.New("ndms busy")}
	cleanerFail := NewMasqueCleaner(dir3, st3, rtFail, filepath.Join(dir3, "no-usque"))
	cleanerFail.verifyPIDFn = func(int, string, string) bool { return false }
	cleanerFail.findOrphansFn = func(string, string, string) []int { return nil }
	cleanerFail.killPIDsFn = func(context.Context, []int) {}
	if err := cleanerFail.Cleanup(context.Background()); err == nil {
		t.Fatal("expected Cleanup to return error when DeleteNDMS fails")
	}
	if rem := st3.MasqueTunnels(); len(rem) != 1 || rem[0].ID != "masque-retry" {
		t.Fatalf("expected tunnel retained in store on DeleteNDMS failure, got %+v", rem)
	}
}

func TestMasqueManager_SuperviseReReadsFreshDefaultRouteUnderNDMSLock(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 30}
	svc, _ := setupTestMasqueService(t, rt)
	svc.masque.sleepFn = func(_ context.Context, _ time.Duration) error { return nil }

	if err := svc.d.Store.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-race-1", Name: "Race Tunnel", Enabled: true, DefaultRoute: true,
		OpkgIndex: 30, Iface: "opkgtun30", NDMSName: "OpkgTun30", NDMSDesc: "Race Tunnel",
		AddressV4: "172.16.0.9", Endpoint: "162.159.198.1:443",
		Masque:  MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		Account: MasqueAccount{ID: "r1", Token: "t1", PrivateKey: "p1", EndpointPubKey: "pub1", AddressV4: "172.16.0.9"},
	}); err != nil {
		t.Fatal(err)
	}

	var mu sync.Mutex
	attempt := 0
	inSecondWait := make(chan struct{})
	releaseSecondWait := make(chan struct{})
	configuredDone := make(chan struct{})
	var doneOnce sync.Once

	svc.d.OnWatchChanged = func() {
		for _, c := range rt.snapshotCalls() {
			if strings.HasPrefix(c, "configure:OpkgTun30:") {
				doneOnce.Do(func() { close(configuredDone) })
			}
		}
	}
	svc.masque.spawnFn = func(string, []string) (masqueProcessHandle, error) {
		return newFakeMasqueProc(), nil
	}
	svc.masque.ifaceWaitFn = func(ctx context.Context, _ string, _ masqueProcessHandle) error {
		mu.Lock()
		attempt++
		cur := attempt
		mu.Unlock()
		if cur == 1 {
			return errors.New("initial boot wait timeout")
		}
		if cur == 2 {
			close(inSecondWait)
			select {
			case <-releaseSecondWait:
				return nil
			case <-ctx.Done():
				return ctx.Err()
			}
		}
		return nil
	}

	// Start with keepSupervisorOnErr=true so supervise retries with ndmsConfigured=false.
	if err := svc.masque.start(context.Background(), "masque-race-1", true, true); err == nil {
		t.Fatal("expected initial start attempt to fail and hand off to supervisor")
	}

	select {
	case <-inSecondWait:
	case <-time.After(15 * time.Second):
		t.Fatal("supervisor did not reach second ifaceWait")
	}

	// Toggle DefaultRoute to false concurrently while supervise is inside ifaceWait.
	if err := svc.masque.SetDefaultRoute(context.Background(), "masque-race-1", false); err != nil {
		t.Fatalf("SetDefaultRoute failed: %v", err)
	}
	close(releaseSecondWait)

	select {
	case <-configuredDone:
	case <-time.After(15 * time.Second):
		t.Fatal("supervisor did not reach ConfigureNDMS")
	}

	calls := rt.snapshotCalls()
	if !slices.Contains(calls, "configure:OpkgTun30:opkgtun30:172.16.0.9:def=false") {
		t.Fatalf("expected supervisor ConfigureNDMS to use fresh DefaultRoute=false, got calls=%v", calls)
	}
	if slices.Contains(calls, "configure:OpkgTun30:opkgtun30:172.16.0.9:def=true") {
		t.Fatalf("supervisor overwrote NDMS with stale DefaultRoute=true: calls=%v", calls)
	}
}

func TestMasqueManager_StopCleansUpOrphanBeforeRemovingPIDAndDownNDMS(t *testing.T) {
	rt := &fakeMasqueRuntime{supported: true, nextIdx: 31}
	svc, _ := setupTestMasqueService(t, rt)

	if err := svc.d.Store.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-orphan-stop", Name: "Orphan Stop", Enabled: false, DefaultRoute: true,
		OpkgIndex: 31, Iface: "opkgtun31", NDMSName: "OpkgTun31", NDMSDesc: "Orphan Stop",
		AddressV4: "172.16.0.11", Endpoint: "162.159.198.1:443",
		Masque:  MasqueParams{Transport: MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
		Account: MasqueAccount{ID: "r1", Token: "t1", PrivateKey: "p1", EndpointPubKey: "pub1", AddressV4: "172.16.0.11"},
	}); err != nil {
		t.Fatal(err)
	}

	// Simulate surviving runtime PID file from a crashed daemon while no supervisor is active.
	svc.masque.writeRuntimePID("masque-orphan-stop", 55555)
	pidPath := svc.masque.runtimePIDPath("masque-orphan-stop")

	var events []string
	var pidExistedDuringCleanup bool
	svc.masque.orphanCleanupFn = func(_ context.Context, id, iface, _ string) {
		if _, err := os.Stat(pidPath); err == nil {
			pidExistedDuringCleanup = true
		}
		events = append(events, "orphan:"+id+":"+iface)
	}

	if err := svc.masque.Stop(context.Background(), "masque-orphan-stop"); err != nil {
		t.Fatalf("Stop failed: %v", err)
	}
	if !pidExistedDuringCleanup {
		t.Fatal("expected PID file to still exist when orphanCleanupFn runs")
	}
	if !slices.Contains(events, "orphan:masque-orphan-stop:opkgtun31") {
		t.Fatalf("expected Stop to run orphan cleanup, got %v", events)
	}
	if _, err := os.Stat(pidPath); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("expected PID file removed after Stop, err=%v", err)
	}
	if !slices.Contains(rt.snapshotCalls(), "down:OpkgTun31") {
		t.Fatalf("expected DownNDMS after orphan cleanup, calls=%v", rt.snapshotCalls())
	}
}
