package router

import (
	"context"
	"errors"
	"net/netip"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"strings"
)

// errProbeIPTables returns an IPTables whose probes always error — GetStatus
// calls Probe() and the orched harness leaves IPTables nil, which would panic.
func errProbeIPTables() *IPTables {
	return &IPTables{
		v6:             nopV6{},
		runIPTables:    func(context.Context, ...string) error { return errors.New("no chain") },
		runIPTablesOut: func(context.Context, ...string) (string, error) { return "", errors.New("no chain") },
		// Швы ip: первотиковый свип (F22) зовёт Uninstall, а тот идёт в
		// drainFwmarkRules — без них nil-deref. Ошибка, а не nil, обрывает
		// слив на первом проходе вместо maxIPRuleDrainPasses холостых.
		runIP:    func(context.Context, ...string) error { return errors.New("no rule") },
		runIPOut: func(context.Context, ...string) (string, error) { return "", errors.New("no rule") },
	}
}

// ---------------------------------------------------------------------------
// Dispatch: fakeip-tun mode routes Reconcile to reconcileFakeIPTun; tproxy mode
// still uses the installed-check switch.
// ---------------------------------------------------------------------------

func TestReconcile_DispatchesFakeIPTun(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	// IPTables that errors on every probe — exactly the fakeip-tun reality.
	h.svc.deps.IPTables = errProbeIPTables()

	// Provision first so Enabled=true + provisioned + live, then a Reconcile must
	// take the drift-heal arm (NOT the tproxy switch, NOT Enable re-provision).
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}
	h.log.calls = nil

	if err := h.svc.Reconcile(context.Background()); err != nil {
		t.Fatalf("Reconcile: %v", err)
	}
	// Drift-heal re-adds the pool route idempotently — a fakeip-only call that the
	// tproxy switch would never make. No new Create (no re-provision).
	if !h.log.has("AddRoute:198.18.0.0:255.254.0.0:OpkgTun0") {
		t.Errorf("expected drift-heal to re-add the pool route, got %v", h.log.calls)
	}
	if h.log.has("Create:OpkgTun0:public") || h.log.has("Create:OpkgTun1:public") {
		t.Errorf("drift-heal must not re-provision, got %v", h.log.calls)
	}
}

// tproxy Reconcile must still flow through the installed-check switch and never
// touch the fakeip deps.
func TestReconcile_TproxyStillUsesSwitch(t *testing.T) {
	settingsStore := newTestSettingsStore(t, storage.SingboxRouterSettings{
		RoutingMode:   "tproxy",
		DeviceMode:    "all",
		WANAutoDetect: true,
		Enabled:       false, // disabled + nothing installed → switch returns nil (no-op)
	})
	singbox := newTestSingbox(t)
	log := &callLog{}
	svc := newTestService(t, Deps{
		Settings:       settingsStore,
		Policies:       &fakeAccessPolicyProvider{},
		IPTables:       newStubIPTables(func(context.Context, string) error { return nil }),
		Singbox:        singbox,
		WANIPCollector: &fakeWANIPCollector{},
		OpkgTun:        &recOpkgTun{log: log},
		StaticRoutes:   &recStaticRoutes{log: log},
		OpkgTunIndices: &recIndices{live: map[int]bool{}},
		FakeIPTun:      DefaultFakeIPTunParams(),
	})

	if err := svc.Reconcile(context.Background()); err != nil {
		t.Fatalf("Reconcile (tproxy): %v", err)
	}
	if len(log.calls) != 0 {
		t.Errorf("tproxy Reconcile must not call any fakeip dep, got %v", log.calls)
	}
}

// ---------------------------------------------------------------------------
// !Enabled → Disable (teardown).
// ---------------------------------------------------------------------------

func TestReconcileFakeIPTun_DisabledDisables(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h) // provisions + clears log + live index 0

	// Flip persisted Enabled=false so reconcile takes the Disable arm.
	all, _ := h.store.Load()
	all.SingboxRouter.Enabled = false
	if err := h.store.Update(func(cur *storage.Settings) error { *cur = *all; return nil }); err != nil {
		t.Fatalf("Save: %v", err)
	}

	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	// disableFakeIPTun teardown ran (снятие маршрута пула есть только у fakeip).
	if !h.log.has("RemoveRoute:198.18.0.0:OpkgTun0") {
		t.Errorf("disabled reconcile must run teardown, got %v", h.log.calls)
	}
	if st := h.loadFakeIP(t); st == nil || st.Provisioned {
		t.Errorf("FakeIP persist = %+v, want held after teardown", st)
	}
}

// ---------------------------------------------------------------------------
// Drift-heal must NOT clear the sticky master-Stop intent. The reprovision
// branch dispatches through enableLocked(ctx, false): a periodic reconcile (or
// the first post-reboot reconcile) that re-provisions a vanished iface must
// honour a user's prior master-Stop, never silently wipe it. Regression for
// the adversarial finding on the unconditional Enable→ClearManualStop.
// ---------------------------------------------------------------------------

func TestReconcileFakeIPTun_Reprovision_DoesNotClearManualStop(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	// Provision once via the USER path (this one is allowed to clear).
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	sb := h.svc.deps.Singbox.(*fakeSingbox)
	sb.clearManualStopCalls = 0 // reset: count only what the drift-heal does.

	// Iface vanished → reconcile takes the reprovision (Enable) arm.
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{}}
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	if sb.clearManualStopCalls != 0 {
		t.Errorf("drift-heal reprovision must NOT clear master-Stop intent, ClearManualStop calls = %d", sb.clearManualStopCalls)
	}
	// Sanity: the reprovision actually happened (proves the arm was taken).
	if !h.log.has("Create:OpkgTun0:public") {
		t.Errorf("expected re-provision Create, got %v", h.log.calls)
	}
}

// enableLocked(ctx, false) is the drift-heal entry; it must skip the clear in
// tproxy mode too. Direct unit assertion on the seam, independent of the
// Reconcile dispatch wiring.
func TestEnableLocked_DriftHeal_TproxySkipsClearManualStop(t *testing.T) {
	settingsStore := newTestSettingsStore(t, storage.SingboxRouterSettings{
		RoutingMode:   "tproxy",
		DeviceMode:    "all",
		WANAutoDetect: true,
	})
	singbox := newTestSingbox(t)
	singbox.isRunningFn = func() (bool, int) { return true, 1234 }
	stubListeningProbe(t, func() bool { return true })
	svc := newTestService(t, Deps{
		Settings:           settingsStore,
		Policies:           &fakeAccessPolicyProvider{},
		IPTables:           newStubIPTables(func(context.Context, string) error { return nil }),
		Singbox:            singbox,
		WANIPCollector:     &fakeWANIPCollector{},
		NetfilterPreflight: func(context.Context) error { return nil },
	})

	if err := svc.enableLocked(context.Background(), false); err != nil {
		t.Fatalf("enableLocked(false): %v", err)
	}
	if singbox.clearManualStopCalls != 0 {
		t.Errorf("drift-heal enableLocked(false) must NOT clear, calls = %d", singbox.clearManualStopCalls)
	}
	// Public Enable (user path) DOES clear — guards the gate both ways.
	if err := svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable (user): %v", err)
	}
	if singbox.clearManualStopCalls != 1 {
		t.Errorf("user Enable must clear exactly once, calls = %d", singbox.clearManualStopCalls)
	}
}

// ---------------------------------------------------------------------------
// Enabled + not-provisioned / iface-gone → Enable (re-provision).
// ---------------------------------------------------------------------------

func TestReconcileFakeIPTun_ReprovisionsWhenGone(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	// Provision once.
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	if c := countCalls(h.log, "Create:OpkgTun0:public"); c != 1 {
		t.Fatalf("after Enable Create count = %d, want 1", c)
	}
	h.log.calls = nil

	// Persist still says provisioned (index 0) but NOTHING is live — the iface
	// vanished. reconcile must fall to Enable, which re-provisions into index 0.
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{}}

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}
	if c := countCalls(h.log, "Create:OpkgTun0:public"); c != 1 {
		t.Errorf("Create count = %d, want 1 (re-provisioned after iface gone): %v", c, h.log.calls)
	}
}

// ---------------------------------------------------------------------------
// DRIFT-HEAL: provisioned + live + sing-box NOT running → restart attempted,
// routes re-added, DNS re-advertised.
// ---------------------------------------------------------------------------

// Единственный рестарт-авторитет — watchdog. fakeip drift-heal при мёртвом
// движке НЕ спавнит сам (раньше звал AutoRestartIfCrashed, #456): только
// гарантирует, что слот включён, и продолжает best-effort heal маршрутов.
// Fail-closed при этом врождён fakeip: pool-маршруты ведут на OpkgTun, чей
// читатель (sing-box) мёртв → трафик к пулу дропается, не течёт в WAN.
func TestReconcileFakeIPTun_DriftHealNoRestartByReconcile(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	// Provision with sing-box running so Enable succeeds.
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}
	h.log.calls = nil

	sb := h.svc.deps.Singbox.(*fakeSingbox)
	sb.isRunningFn = func() (bool, int) { return false, 0 } // мёртв весь тест

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	// Drift-heal must NOT respawn — that is the watchdog's job now.
	if sb.startCalls != 0 {
		t.Errorf("drift-heal must NOT restart (watchdog is the sole authority): startCalls = %d, want 0", sb.startCalls)
	}
	// Route heal still runs best-effort even with the engine down.
	if !h.log.has("AddRoute:198.18.0.0:255.254.0.0:OpkgTun0") {
		t.Errorf("drift-heal must re-add v4 pool route when absent, got %v", h.log.calls)
	}
	if !h.log.has("AddRoute6:fc00::/18:OpkgTun0") {
		t.Errorf("drift-heal must re-add v6 pool route when v4 absent, got %v", h.log.calls)
	}
	// No re-provision.
	if h.log.has("Create:OpkgTun0:public") || h.log.has("Create:OpkgTun1:public") {
		t.Errorf("drift-heal must not re-provision the iface, got %v", h.log.calls)
	}
}

// ---------------------------------------------------------------------------
// DRIFT-HEAL with a healthy sing-box: NO new index allocated, NO Create.
// ---------------------------------------------------------------------------

func TestReconcileFakeIPTun_NoReprovisionWhenHealthy(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	// Index 0 live + a (bogus) re-provision would pick index 1 → proves no realloc.
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}
	h.log.calls = nil

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	if h.log.has("Create:OpkgTun0:public") || h.log.has("Create:OpkgTun1:public") {
		t.Errorf("healthy drift-heal must NOT Create any iface, got %v", h.log.calls)
	}
	// Persist index unchanged.
	if st := h.loadFakeIP(t); st == nil || st.Index != 0 {
		t.Errorf("FakeIP index changed in healthy drift-heal: %+v", st)
	}
	// But it IS a heal: routes re-added idempotently.
	if !h.log.has("AddRoute:198.18.0.0:255.254.0.0:OpkgTun0") {
		t.Errorf("healthy drift-heal still re-adds routes idempotently, got %v", h.log.calls)
	}
}

// TestGetStatus_FakeIPIface asserts the active fakeip iface name is surfaced in
// Status once provisioned in fakeip-tun mode, and is empty when not provisioned.
func TestGetStatus_FakeIPIface(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	h.svc.deps.IPTables = errProbeIPTables()

	// Before provisioning: no fakeip iface in status.
	st0, err := h.svc.GetStatus(context.Background())
	if err != nil {
		t.Fatalf("GetStatus: %v", err)
	}
	if st0.FakeIPIface != "" {
		t.Errorf("FakeIPIface = %q, want empty before provisioning", st0.FakeIPIface)
	}

	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.IPTables = errProbeIPTables()

	st, err := h.svc.GetStatus(context.Background())
	if err != nil {
		t.Fatalf("GetStatus: %v", err)
	}
	if st.FakeIPIface != "opkgtun0" {
		t.Errorf("FakeIPIface = %q, want opkgtun0", st.FakeIPIface)
	}
}

// ---------------------------------------------------------------------------
// Fix B1/B2: drift DETECTION — steady state makes ZERO NDMS mutations per tick.
// ---------------------------------------------------------------------------

// Provisioned + live + running, route PRESENT (stubbed) → the drift-reconcile
// must make NO AddStaticRoute. This is the core of the fix: zero RCI writes in
// steady state.
func TestReconcileFakeIPTun_NoMutationWhenNoDrift(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	// Provision: Enable adds the v4+v6 routes.
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}

	// Steady state: маршруты пула НА МЕСТЕ. Стабим ОБЕ пробы — у v6 своя
	// (прежде re-add v6 висел на сигнале v4, и одной заглушки хватало).
	stubFakeIPPoolRoutePresent(t, func(string, netip.Prefix) bool { return true })
	stubFakeIPPoolRoute6Present(t, func(string, netip.Prefix) bool { return true })

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)

	// ПЕРВЫЙ тик после старта процесса одноразово ассертит permit-ACL
	// (upgrade-путь) — это единственная допустимая мутация, и только раз.
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun (first tick): %v", err)
	}

	h.log.calls = nil // steady state — со ВТОРОГО тика.
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	// ZERO NDMS mutations: no route add (v4 or v6).
	if h.log.has("AddRoute:198.18.0.0:255.254.0.0:OpkgTun0") {
		t.Errorf("steady-state reconcile must NOT add the v4 route, got %v", h.log.calls)
	}
	if h.log.has("AddRoute6:fc00::/18:OpkgTun0") {
		t.Errorf("steady-state reconcile must NOT add the v6 route, got %v", h.log.calls)
	}
	// Proof: the WHOLE tick produced no recorded NDMS call at all.
	if len(h.log.calls) != 0 {
		t.Errorf("steady-state reconcile must make ZERO NDMS mutations, got %v", h.log.calls)
	}
}

// Route ABSENT (stubbed → false) → the drift-reconcile re-adds it.
func TestReconcileFakeIPTun_ReaddsRouteWhenMissing(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}

	// Route drifted away.
	stubFakeIPPoolRoutePresent(t, func(string, netip.Prefix) bool { return false })
	stubFakeIPPoolRoute6Present(t, func(string, netip.Prefix) bool { return false })

	h.log.calls = nil

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	if !h.log.has("AddRoute:198.18.0.0:255.254.0.0:OpkgTun0") {
		t.Errorf("absent v4 route must be re-added, got %v", h.log.calls)
	}
	// У v6 своя проба, и здесь она застаблена в «отсутствует» явно: без стаба
	// тест зависел бы от живого /proc/net/ipv6_route хоста, где opkgtun0 нет.
	if !h.log.has("AddRoute6:fc00::/18:OpkgTun0") {
		t.Errorf("v6 route must be re-added when absent, got %v", h.log.calls)
	}
}

// ---------------------------------------------------------------------------
// Fix B4: a transient LiveOpkgTunIndices error must NOT trigger re-provision.
// ---------------------------------------------------------------------------

// errIndices reports a probe error from LiveOpkgTunIndices.
type errIndices struct{}

func (errIndices) LiveOpkgTunIndices(context.Context) (map[int]bool, error) {
	return nil, errors.New("transient NDMS probe glitch")
}

func TestReconcileFakeIPTun_ProbeErrorNoReprovision(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	// Provision so persist is provisioned (index 0).
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	if c := countCalls(h.log, "Create:OpkgTun0:public"); c != 1 {
		t.Fatalf("after Enable Create count = %d, want 1", c)
	}
	h.log.calls = nil

	// The liveness probe now ERRORS. A transient glitch must NOT be read as
	// "iface gone" → no Enable re-provision (no new Create / no new index).
	h.svc.deps.OpkgTunIndices = errIndices{}

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	if h.log.has("Create:OpkgTun0:public") || h.log.has("Create:OpkgTun1:public") {
		t.Errorf("probe error must NOT re-provision, got %v", h.log.calls)
	}
}

// TestReconcileFakeIPTun_RevivalEnablesSlotFakeIPNotSlotRouter asserts that
// when a dead sing-box is restarted by the drift-heal, the reconcile re-enables
// the FAKEIP slot (21-fakeip.json) and NOT the tproxy router slot (20-router.json).
func TestReconcileFakeIPTun_RevivalEnablesSlotFakeIPNotSlotRouter(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")

	// Provision with sing-box running.
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}
	h.log.calls = nil

	// Manually flip SlotFakeIP OFF to simulate it having been disabled (e.g.
	// after a prior disable or crash) — the reconcile must re-enable it.
	if err := h.svc.deps.Orch.SetEnabled(orchestrator.SlotFakeIP, false); err != nil {
		t.Fatalf("pre-flip SlotFakeIP off: %v", err)
	}
	// SlotRouter stays OFF (XOR invariant set by Enable).
	if slotEnabled(t, h.svc, orchestrator.SlotRouter) {
		t.Fatal("precondition: SlotRouter must be off (XOR)")
	}

	// Model a dead sing-box: IsRunning returns false on the first probe (the
	// drift-heal liveness check), then true (waitForSingbox + DNS).
	sb := h.svc.deps.Singbox.(*fakeSingbox)
	calls := 0
	sb.isRunningFn = func() (bool, int) {
		calls++
		if calls == 1 {
			return false, 0
		}
		return true, 1234
	}

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	// After revival, SlotFakeIP must be ENABLED (reconcile re-enabled the fakeip slot).
	if !slotEnabled(t, h.svc, orchestrator.SlotFakeIP) {
		t.Error("SlotFakeIP must be ENABLED after fakeip-reconcile revival")
	}
	// SlotRouter must remain DISABLED — revival must NOT toggle the tproxy slot.
	if slotEnabled(t, h.svc, orchestrator.SlotRouter) {
		t.Error("SlotRouter must remain DISABLED after fakeip-reconcile revival — tproxy slot must not be touched")
	}
}

// Запаркованный слот 21 при ЖИВОМ процессе (provisioned + живой iface) —
// drift-heal обязан вернуть слот в merged-конфиг (ревью #523: раньше слот
// чинился только при мёртвом sing-box, при живом merged-конфиг оставался
// без tun-in навсегда).
func TestReconcileFakeIPTun_ParkedSlotAliveEngine_RepromotesSlot(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h) // Enabled=true персистнут, live index 0

	if err := h.svc.deps.Orch.SetEnabledSilent(orchestrator.SlotFakeIP, false); err != nil {
		t.Fatal(err)
	}
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}
	st, ok := h.svc.slotSnapshot(orchestrator.SlotFakeIP)
	if !ok || !st.Enabled {
		t.Fatal("parked fakeip slot must be re-promoted by drift-heal while the engine is alive")
	}
}

// F26: одиноко пропавший маршрут пула v6 лечится, даже когда v4 на месте.
// Прежде re-add v6 висел на сигнале ОТСУТСТВИЯ v4 («ставим вместе на Enable,
// значит и пропадают вместе» — v1-эвристика), и это давало fail-OPEN там, где
// у v4 fail-closed: v6-трафик пула уходил в WAN мимо туннеля до тех пор, пока
// не пропадёт заодно и v4.
func TestReconcileFakeIPTun_PoolV6HealsWhenV4Present(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}
	h.log.calls = nil

	stubFakeIPPoolRoutePresent(t, func(string, netip.Prefix) bool { return true })
	stubFakeIPPoolRoute6Present(t, func(string, netip.Prefix) bool { return false })

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	var v6Added bool
	for _, c := range h.log.calls {
		if strings.HasPrefix(c, "AddRoute6:fc00::/18") {
			v6Added = true
		}
		if strings.HasPrefix(c, "AddRoute:198.18") {
			t.Fatalf("v4 на месте — переустанавливать его не должны: %v", h.log.calls)
		}
	}
	if !v6Added {
		t.Fatalf("пропавший маршрут пула v6 не восстановлен: %v", h.log.calls)
	}
}

// F22: после рестарта демона в fakeip-режиме могли выжить чужие AWGM-цепочки
// прежнего tproxy-режима — они заворачивают policy-трафик в порт без
// слушателя, и не лечит их никто: fakeip своего netfilter не ставит, а
// Uninstall best-effort и ошибки не возвращает (F79), поэтому провал шага
// внутри Disable не наблюдаем. Первый тик реконсиляции обязан свипнуть один раз,
// второй — молчать.
func TestReconcileFakeIPTun_FirstTickSweepsForeignNetfilter(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	h.svc.deps.OpkgTunIndices = &recIndices{live: map[int]bool{0: true}}

	// Шов записи — cleanupHook, первый оператор Uninstall (как в
	// policytun_disable_test.go).
	ipt := newStubIPTables(func(context.Context, string) error { return nil })
	ipt.cleanupHook = func() { h.log.add("Uninstall") }
	h.svc.deps.IPTables = ipt
	// Свежий процесс: про установленное состояние ничего не известно.
	h.svc.netfilterStateKnown = false
	h.log.calls = nil

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("тик 1: %v", err)
	}
	if got := countCalls(h.log, "Uninstall"); got != 1 {
		t.Fatalf("тик 1: Uninstall вызван %d раз, want 1 (свип чужих цепочек)", got)
	}

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("тик 2: %v", err)
	}
	if got := countCalls(h.log, "Uninstall"); got != 1 {
		t.Errorf("тик 2: Uninstall вызван ещё раз (всего %d) — свип обязан быть разовым", got)
	}
}

// F109: heal1140SlotMigration обобщён на два слота — эта проверка мирроит
// TestReconcilePolicyTun_Heal1140SlotMigration (router-slot ветка), но для
// 21-fakeip.json. Слот, поднятый до миграции на sing-box 1.14, годами
// оставался бы в устаревшей форме (download_detour/gso/endpoint_independent_nat),
// потому что fakeip-tun не проходит через reconcileInstalled/reconcilePolicyTun.
func TestReconcileFakeIPTun_Heal1140SlotMigration(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h) // Enable + live index + очистка лога

	legacy := `{
		"inbounds": [{
			"type": "tun", "tag": "tun-in", "interface_name": "OpkgTun0",
			"address": ["172.18.0.1/30"], "mtu": 1400, "stack": "gvisor",
			"udp_timeout": "5m0s", "auto_route": false, "auto_redirect": false,
			"strict_route": false, "gso": false, "endpoint_independent_nat": false
		}],
		"outbounds": [{"type": "direct", "tag": "direct"}],
		"route": {
			"rule_set": [{
				"tag": "geosite-x", "type": "remote", "format": "binary",
				"url": "https://example.com/x.srs", "update_interval": "24h",
				"download_detour": "direct"
			}],
			"rules": [{"action": "route", "rule_set": ["geosite-x"], "outbound": "direct"}],
			"final": "direct"
		}
	}`
	activePath := filepath.Join(h.dir, "21-fakeip.json")
	if err := os.WriteFile(activePath, []byte(legacy), 0644); err != nil {
		t.Fatalf("write legacy config: %v", err)
	}

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	raw, err := os.ReadFile(activePath)
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	for _, want := range []string{`"http_clients"`, `"http_client"`} {
		if !strings.Contains(string(raw), want) {
			t.Errorf("migrated slot missing %s: %s", want, raw)
		}
	}
	for _, gone := range []string{"download_detour", "gso", "endpoint_independent_nat"} {
		if strings.Contains(string(raw), gone) {
			t.Errorf("migrated slot still has legacy key %q: %s", gone, raw)
		}
	}

	before, err := os.Stat(activePath)
	if err != nil {
		t.Fatalf("stat: %v", err)
	}
	time.Sleep(10 * time.Millisecond)

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun (2nd tick): %v", err)
	}

	after, err := os.Stat(activePath)
	if err != nil {
		t.Fatalf("stat after: %v", err)
	}
	if !after.ModTime().Equal(before.ModTime()) {
		t.Errorf("second reconcile tick rewrote already-migrated slot (before=%v after=%v)", before.ModTime(), after.ModTime())
	}
}

// F114: смена udpTimeout/udpNatMax доезжает до fakeip tun-in без
// Disable/Enable — до фикса tun-in строится только на enable
// (ensureFakeIPOverlay), и UpdateSettings оставался мёртвым до перезапуска
// режима.
func TestReconcileFakeIPTun_HealsUDPSettings(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	sr.UDPTimeout = "10m0s"
	sr.UDPNATMax = 8192

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	activePath := filepath.Join(h.dir, "21-fakeip.json")
	raw, err := os.ReadFile(activePath)
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	cfg, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active: %v", err)
	}
	var tun *Inbound
	for i := range cfg.Inbounds {
		if cfg.Inbounds[i].Tag == "tun-in" {
			tun = &cfg.Inbounds[i]
		}
	}
	if tun == nil {
		t.Fatal("tun-in инбаунд отсутствует")
	}
	if tun.UDPTimeout != "10m0s" || tun.UDPNATMax != 8192 {
		t.Errorf("tun-in UDPTimeout=%q UDPNATMax=%d, want 10m0s/8192", tun.UDPTimeout, tun.UDPNATMax)
	}
	ruleOK := false
	for _, r := range cfg.Route.Rules {
		if isSystemUDPTimeoutRule(r) {
			ruleOK = r.UDPTimeout == "10m0s"
		}
	}
	if !ruleOK {
		t.Error("route-options правило udp_timeout не обновлено до 10m0s")
	}

	before, err := os.Stat(activePath)
	if err != nil {
		t.Fatalf("stat: %v", err)
	}
	time.Sleep(10 * time.Millisecond)

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun (2nd tick): %v", err)
	}
	after, err := os.Stat(activePath)
	if err != nil {
		t.Fatalf("stat after: %v", err)
	}
	if !after.ModTime().Equal(before.ModTime()) {
		t.Errorf("второй тик без изменений переписал слот (before=%v after=%v)", before.ModTime(), after.ModTime())
	}
}

// F114 fix round 1: guard в healTunSettings обязан ловить не только
// расхождение полей tun-in, но и пропавшее/устаревшее route-options
// правило — иначе при уже верных полях инбаунда heal no-op'ится навсегда,
// хотя правило снято. Инбаунд не трогаем (sr не меняем — дефолт "5m0s"),
// вырезаем ТОЛЬКО правило.
func TestReconcileFakeIPTun_HealsMissingUDPTimeoutRule(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)

	activePath := filepath.Join(h.dir, "21-fakeip.json")
	raw, err := os.ReadFile(activePath)
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	cfg, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active: %v", err)
	}
	cfg.EnsureUDPTimeoutRule("") // снимает правило, ничего не добавляя
	if err := h.svc.persistFakeIPConfig(context.Background(), cfg); err != nil {
		t.Fatalf("persistFakeIPConfig: %v", err)
	}

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}

	raw, err = os.ReadFile(activePath)
	if err != nil {
		t.Fatalf("read active (после): %v", err)
	}
	after, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active (после): %v", err)
	}
	ruleOK := false
	for _, r := range after.Route.Rules {
		if isSystemUDPTimeoutRule(r) {
			ruleOK = r.UDPTimeout == "5m0s"
		}
	}
	if !ruleOK {
		t.Error("route-options правило udp_timeout не восстановлено")
	}

	before, err := os.Stat(activePath)
	if err != nil {
		t.Fatalf("stat: %v", err)
	}
	time.Sleep(10 * time.Millisecond)

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun (2nd tick): %v", err)
	}
	afterStat, err := os.Stat(activePath)
	if err != nil {
		t.Fatalf("stat after: %v", err)
	}
	if !afterStat.ModTime().Equal(before.ModTime()) {
		t.Errorf("второй тик без изменений переписал слот (before=%v after=%v)", before.ModTime(), afterStat.ModTime())
	}
}

// fakeip: адрес tun'а, снятый мимо NDMS, повторяется через NDMS, а флаг
// external_configuration доводится до пиннутого бинаря (см. policy-tun-близнецы).
func TestReconcileFakeIPTun_HealsTunAddressAndExternalConfiguration(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	h.svc.deps.Singbox.(*fakeSingbox).tunHotReload = true
	stubTunKernelAddrs(t)
	stubExternalFlipFast(t)
	h.log.calls = nil

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}
	if !h.log.has("SetAddress:OpkgTun0:172.18.0.1:255.255.255.252") {
		t.Errorf("IPv4 не повторён через NDMS: %v", h.log.calls)
	}
	raw, err := os.ReadFile(filepath.Join(h.dir, "21-fakeip.json"))
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	cfg, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active: %v", err)
	}
	ok := false
	for _, in := range cfg.Inbounds {
		if in.Tag == "tun-in" {
			ok = in.ExternalConfiguration
		}
	}
	if !ok {
		t.Error("флаг external_configuration не доведён до tun-in слота 21")
	}
}

// fakeipTunExternal читает флаг external_configuration tun-in из слота 21.
func fakeipTunExternal(t *testing.T, h *fakeIPEnableHarness) bool {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join(h.dir, "21-fakeip.json"))
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	cfg, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active: %v", err)
	}
	for _, in := range cfg.Inbounds {
		if in.Tag == "tun-in" {
			return in.ExternalConfiguration
		}
	}
	t.Fatal("tun-in отсутствует в слоте 21")
	return false
}

// Правка конфига fakeip пользователем не переключает флаг: переход на него под
// живым инстансом без флага снимает адрес, и закрывает этот переход только тик
// (completeExternalFlip). Overlay переносит флаг из слота как есть.
func TestFakeIPWithConfig_OverlayKeepsExternalConfiguration(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h) // бинарь не пиннутый — флаг false
	sb := h.svc.deps.Singbox.(*fakeSingbox)
	sb.tunHotReload = true // бинарь обновили, тик ещё не прошёл

	noop := func(*RouterConfig) error { return nil }
	if err := h.svc.fakeipWithConfig(context.Background(), "test", noop); err != nil {
		t.Fatalf("fakeipWithConfig: %v", err)
	}
	if fakeipTunExternal(t, h) {
		t.Error("правка пользователя включила флаг мимо тика")
	}

	// Флаг уже стоит (тик прошёл) — правка его не снимает.
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	stubTunKernelAddrs(t, "172.18.0.1", "fdfe:dcba:9876::1")
	stubExternalFlipFast(t)
	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}
	if !fakeipTunExternal(t, h) {
		t.Fatal("фикстура: тик обязан включить флаг")
	}
	sb.tunHotReload = false
	if err := h.svc.fakeipWithConfig(context.Background(), "test", noop); err != nil {
		t.Fatalf("fakeipWithConfig (2): %v", err)
	}
	if !fakeipTunExternal(t, h) {
		t.Error("правка пользователя сняла флаг мимо тика")
	}
}

func TestFakeIPEnable_WritesExternalConfiguration(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	h.svc.deps.Singbox.(*fakeSingbox).tunHotReload = true
	if err := h.svc.enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	raw, err := os.ReadFile(filepath.Join(h.dir, "21-fakeip.json"))
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	cfg, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active: %v", err)
	}
	found := false
	for _, in := range cfg.Inbounds {
		if in.Tag == "tun-in" {
			found = in.ExternalConfiguration
		}
	}
	if !found {
		t.Error("включение не записало external_configuration в tun-in")
	}
}

// Тиковый heal адреса в fakeip — без перехода (флаг уже стоит).
func TestReconcileFakeIPTun_HealsTunAddressWithoutFlip(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	h.svc.deps.Singbox.(*fakeSingbox).tunHotReload = true
	provisionForDisable(t, h)
	if !fakeipTunExternal(t, h) {
		t.Fatal("фикстура: флаг после включения")
	}
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	stubTunKernelAddrs(t, "fdfe:dcba:9876::1")
	applies := stubExternalFlipApply(t, nil)
	h.log.calls = nil

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}
	if !h.log.has("SetAddress:OpkgTun0:172.18.0.1:255.255.255.252") {
		t.Errorf("IPv4 не возвращён тиком: %v", h.log.calls)
	}
	if *applies != 0 {
		t.Errorf("без перехода применять нечего, применений %d", *applies)
	}
}

// F634: то же для слота fakeip — tun-in без dns_mode лечится тиком.
func TestReconcileFakeIPTun_HealsMissingDNSMode(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)

	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)

	activePath := filepath.Join(h.dir, "21-fakeip.json")
	raw, err := os.ReadFile(activePath)
	if err != nil {
		t.Fatalf("read active: %v", err)
	}
	cfg, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active: %v", err)
	}
	for i := range cfg.Inbounds {
		if cfg.Inbounds[i].Tag == "tun-in" {
			cfg.Inbounds[i].DNSMode = ""
		}
	}
	if err := h.svc.persistFakeIPConfig(context.Background(), cfg); err != nil {
		t.Fatalf("persistFakeIPConfig: %v", err)
	}

	if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
		t.Fatalf("reconcileFakeIPTun: %v", err)
	}
	raw, err = os.ReadFile(activePath)
	if err != nil {
		t.Fatalf("read active (после): %v", err)
	}
	after, err := parseRouterConfigBytes(raw)
	if err != nil {
		t.Fatalf("parse active (после): %v", err)
	}
	if got := findInbound(after, "tun-in").DNSMode; got != "hijack" {
		t.Errorf("dns_mode = %q, want hijack", got)
	}
}

// Слоты, записанные до F1069, правила sniff не несут, хотя переключатель
// включён: сверка приводит их к настройке одной записью.
func TestReconcileFakeIPTun_HealsSniffRule(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	if got := overlaySniffs(t, h); got != 0 {
		t.Fatalf("исходный слот уже с правилом sniff: %d", got)
	}
	h.svc.deps.Singbox.(*fakeSingbox).tunLoopSafe = true
	activePath := filepath.Join(h.dir, "21-fakeip.json")
	for _, want := range []bool{true, false} {
		sr.SnifferEnabled = want
		if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
			t.Fatalf("reconcileFakeIPTun: %v", err)
		}
		if got := overlaySniffs(t, h); (got == 1) != want || got > 1 {
			t.Fatalf("snifferEnabled=%v: правил sniff %d", want, got)
		}
		old := time.Now().Add(-time.Hour)
		if err := os.Chtimes(activePath, old, old); err != nil {
			t.Fatal(err)
		}
		if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
			t.Fatalf("reconcileFakeIPTun (2-й тик): %v", err)
		}
		if st, err := os.Stat(activePath); err != nil || time.Since(st.ModTime()) < time.Minute {
			t.Errorf("snifferEnabled=%v: повторный тик переписал слот (%v)", want, err)
		}
	}
}

// Сверка следует за ядром: обновили — правило появляется, откатили — исчезает,
// версия временно неизвестна — остаётся как было. Пока ядро старое, а
// переключатель включён, статус говорит, что сниффер не действует.
func TestReconcileFakeIPTun_SniffFollowsEngine(t *testing.T) {
	h := newFakeIPEnableHarness(t, "")
	provisionForDisable(t, h)
	if err := h.store.Update(func(cur *storage.Settings) error {
		cur.SingboxRouter.Enabled, cur.SingboxRouter.SnifferEnabled = true, true
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	all, _ := h.store.Load()
	sr, _ := NormalizeSingboxRouterSettings(all.SingboxRouter)
	sb := h.svc.deps.Singbox.(*fakeSingbox)
	for i, step := range []struct {
		safe, unknown bool
		sniffs        int
		warned        bool
	}{
		{safe: false, sniffs: 0, warned: true},
		{unknown: true, sniffs: 0},
		{safe: true, sniffs: 1},
		{unknown: true, sniffs: 1},
		{safe: false, sniffs: 0, warned: true},
	} {
		sb.tunLoopSafe, sb.versionUnknown = step.safe, step.unknown
		if err := h.svc.reconcileFakeIPTun(context.Background(), sr); err != nil {
			t.Fatalf("шаг %d: reconcileFakeIPTun: %v", i, err)
		}
		if got := overlaySniffs(t, h); got != step.sniffs {
			t.Errorf("шаг %d: правил sniff %d, want %d", i, got, step.sniffs)
		}
		st, err := h.svc.GetStatus(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if got := issueOfKind(st.Issues, issueFakeIPSniffInert) != nil; got != step.warned {
			t.Errorf("шаг %d: замечание %v, want %v", i, got, step.warned)
		}
	}

	// Выключенный сниффер замечания не даёт.
	if err := h.store.Update(func(cur *storage.Settings) error { cur.SingboxRouter.SnifferEnabled = false; return nil }); err != nil {
		t.Fatal(err)
	}
	st, err := h.svc.GetStatus(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if issueOfKind(st.Issues, issueFakeIPSniffInert) != nil {
		t.Error("замечание при выключенном сниффере")
	}
}
