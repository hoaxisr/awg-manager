package query

import (
	"context"
	"fmt"
	"go.uber.org/goleak"

	"github.com/hoaxisr/awg-manager/internal/testutil"
	"os"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
)

const ifaceListPath = "/show/interface/"

// TestMain installs a permissive kernelIfaceExists for the whole package.
// Test fixtures use synthetic kernel names ("nwg0", "br0", "ppp0", "eth3")
// that don't exist on the dev machine; without an override the production
// /sys/class/net check would reject all of them and the trust-cache path
// in ResolveSystemName would never be exercised. Individual tests that
// specifically want to exercise the kernel-missing rejection path
// override the hook locally.
func TestMain(m *testing.M) {
	orig := kernelIfaceExists
	kernelIfaceExists = func(name string) bool { return name != "" }
	testutil.Main(m, goleak.Cleanup(func(code int) {
		kernelIfaceExists = orig
		os.Exit(code)
	}))
}

// sample /show/interface/ response with two interfaces — one running
// Wireguard with full set of fields and uptime, plus a Bridge.
const sampleIfaceList = `{
	"Wireguard0": {
		"id": "Wireguard0",
		"interface-name": "nwg0",
		"type": "Wireguard",
		"description": "my tunnel",
		"state": "up",
		"link": "up",
		"connected": "yes",
		"security-level": "public",
		"address": "10.0.0.2",
		"mask": "255.255.255.255",
		"uptime": 3600,
		"summary": {"layer": {"ipv4": "running", "conf": "running"}}
	},
	"Bridge0": {
		"id": "Bridge0",
		"interface-name": "br0",
		"type": "Bridge",
		"state": "up",
		"link": "up",
		"security-level": "private"
	}
}`

// === Bootstrap + List ===

func TestInterfaceStore_Bootstrap_PopulatesFromList(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	got, err := s.List(context.Background())
	if err != nil {
		t.Fatalf("List: %v", err)
	}
	if len(got) != 2 {
		t.Fatalf("List len: want 2, got %d", len(got))
	}
	if fg.Calls(ifaceListPath) != 1 {
		t.Errorf("bootstrap calls: want 1, got %d", fg.Calls(ifaceListPath))
	}

	// Subsequent reads must NOT re-bootstrap — the map is the cache.
	_, _ = s.List(context.Background())
	_, _ = s.Get(context.Background(), "Wireguard0")
	if got := fg.Calls(ifaceListPath); got != 1 {
		t.Errorf("after reads: want still 1 (cached), got %d", got)
	}
}

func TestInterfaceStore_Bootstrap_Concurrent_OneFetch(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	var wg sync.WaitGroup
	for i := 0; i < 16; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			_, _ = s.Get(context.Background(), "Wireguard0")
		}()
	}
	wg.Wait()

	if got := fg.Calls(ifaceListPath); got != 1 {
		t.Errorf("16 concurrent boots: want 1 fetch, got %d", got)
	}
}

// === Get ===

func TestInterfaceStore_Get_Present(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	got, err := s.Get(context.Background(), "Wireguard0")
	if err != nil {
		t.Fatalf("Get: %v", err)
	}
	if got == nil {
		t.Fatalf("Get: want non-nil")
	}
	if got.ID != "Wireguard0" || got.SystemName != "nwg0" {
		t.Errorf("Get fields: %#v", got)
	}
}

// Critical regression test for the original bug: Get for an absent name
// must NOT issue a HTTP probe to /show/interface/<name>. The list cache
// is authoritative.
func TestInterfaceStore_Get_Absent_NoHTTP(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	got, err := s.Get(context.Background(), "OpkgTun10")
	if err != nil {
		t.Fatalf("Get absent: want no error, got %v", err)
	}
	if got != nil {
		t.Fatalf("Get absent: want nil interface, got %#v", got)
	}
	if got := fg.Calls("/show/interface/OpkgTun10"); got != 0 {
		t.Errorf("Get absent: must not probe single-name endpoint, got %d HTTP calls", got)
	}
}

func TestInterfaceStore_Get_ReturnsCopy(t *testing.T) {
	// Mutating the returned *Interface must not affect the cached entry.
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	first, _ := s.Get(context.Background(), "Wireguard0")
	first.Description = "MUTATED"

	second, _ := s.Get(context.Background(), "Wireguard0")
	if second.Description != "my tunnel" {
		t.Errorf("Get must return a copy, but cached entry was mutated: %q", second.Description)
	}
}

// === GetProxy ===

func TestInterfaceStore_GetProxy_PresentAndAbsent(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"Proxy0": {"id":"Proxy0","type":"Proxy","description":"sing-box outbound","state":"up","link":"up"}
	}`)
	s := NewInterfaceStore(fg, NopLogger())

	p, err := s.GetProxy(context.Background(), "Proxy0")
	if err != nil {
		t.Fatalf("GetProxy(Proxy0): %v", err)
	}
	if p == nil || !p.Exists || !p.Up || p.Type != "Proxy" {
		t.Errorf("Proxy0: %#v", p)
	}

	absent, err := s.GetProxy(context.Background(), "Proxy99")
	if err != nil {
		t.Fatalf("GetProxy(Proxy99): %v", err)
	}
	if absent == nil || absent.Exists {
		t.Errorf("Proxy99: want Exists=false, got %#v", absent)
	}
	if absent.Name != "Proxy99" {
		t.Errorf("Proxy99: want Name=Proxy99, got %q", absent.Name)
	}
	if got := fg.Calls("/show/interface/Proxy99"); got != 0 {
		t.Errorf("GetProxy absent must not HTTP probe, got %d calls", got)
	}
}

// === GetDetails ===

func TestInterfaceStore_GetDetails_FromMap(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	d, err := s.GetDetails(context.Background(), "Wireguard0")
	if err != nil {
		t.Fatalf("GetDetails: %v", err)
	}
	if d == nil {
		t.Fatalf("GetDetails: want non-nil")
	}
	if d.State != "up" || d.Link != "up" || !d.Connected {
		t.Errorf("GetDetails fields: %#v", d)
	}
	if d.ConfLayer != "running" {
		t.Errorf("ConfLayer: want running, got %q", d.ConfLayer)
	}
	if d.Intent() != ndms.IntentUp {
		t.Errorf("Intent: want Up, got %v", d.Intent())
	}
	if !d.LinkUp() {
		t.Errorf("LinkUp: want true")
	}
}

func TestInterfaceStore_GetDetails_Absent_NoHTTP(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	d, err := s.GetDetails(context.Background(), "OpkgTun10")
	if err != nil || d != nil {
		t.Errorf("absent: want (nil, nil), got (%#v, %v)", d, err)
	}
	if got := fg.Calls("/show/interface/OpkgTun10"); got != 0 {
		t.Errorf("GetDetails absent must not probe, got %d HTTP calls", got)
	}
}

func TestInterfaceStore_GetDetails_Uptime_FromStartedAt(t *testing.T) {
	// Bootstrap: Uptime=3600 → startedAt computed as now - 1h.
	// GetDetails returns d.Uptime ≈ 3600 (within rounding).
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	d, err := s.GetDetails(context.Background(), "Wireguard0")
	if err != nil {
		t.Fatalf("GetDetails: %v", err)
	}
	if d.Uptime < 3598 || d.Uptime > 3602 {
		t.Errorf("Uptime: want ~3600 (computed from startedAt), got %d", d.Uptime)
	}
}

// === ResolveSystemName ===

func TestInterfaceStore_ResolveSystemName_FromMap(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	got := s.ResolveSystemName(context.Background(), "Wireguard0")
	if got != "nwg0" {
		t.Errorf("ResolveSystemName: want nwg0, got %q", got)
	}
	// system-name resolver must not be hit — mapping is in the list response.
	if got := fg.PostSystemNameCalls("Wireguard0"); got != 0 {
		t.Errorf("system-name resolver must not be probed, got %d calls", got)
	}
}

func TestInterfaceStore_ResolveSystemName_EmptyInputAndUnknownAbsent(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	if got := s.ResolveSystemName(context.Background(), ""); got != "" {
		t.Errorf("empty input: want empty, got %q", got)
	}
	// Absent name AND no fallback resolver fixture: returns "".
	if got := s.ResolveSystemName(context.Background(), "OpkgTun10"); got != "" {
		t.Errorf("absent without resolver fixture: want empty, got %q", got)
	}
}

// Тесты резолвера ниже — на недетерминированном классе (UsbQmi): имя
// Wireguard берётся из таблицы ndms.KernelName и в резолвер не ходит (F570).
//
// Critical regression test: NDMS /show/interface/ list response does
// NOT always populate `interface-name` (notably for Wireguard system
// tunnels — confirmed on Keenetic OS 5.x). When the cached SystemName
// is empty, ResolveSystemName must fall back to the dedicated
// /show/interface/system-name resolver endpoint and return the kernel
// name. Otherwise system-tunnel monitoring picks the NDMS id
// (e.g. "Wireguard0") as the kernel interface name, and `curl
// --interface Wireguard0` fails with "no such device".
func TestInterfaceStore_ResolveSystemName_FallbackOnEmptyCachedName(t *testing.T) {
	fg := newFakeGetter()
	// Bootstrap snapshot WITHOUT interface-name field (mirrors what
	// NDMS actually returns for system Wireguard tunnels in list view).
	fg.SetJSON(ifaceListPath, `{
		"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}
	}`)
	// Fallback resolver returns the kernel name.
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)

	s := NewInterfaceStore(fg, NopLogger())
	got := s.ResolveSystemName(context.Background(), "UsbQmi0")
	if got != "usb0" {
		t.Errorf("fallback resolver: want usb0, got %q", got)
	}
}

// Fallback result must be memoised on the cached entry — second call
// reads from the map without another HTTP probe.
func TestInterfaceStore_ResolveSystemName_FallbackMemoised(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}
	}`)
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)
	s := NewInterfaceStore(fg, NopLogger())

	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")
	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")
	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")

	if got := fg.PostSystemNameCalls("UsbQmi0"); got != 1 {
		t.Errorf("fallback resolver must be probed once and memoised, got %d calls", got)
	}
}

// Critical regression test for the production scenario: NDMS
// /show/interface/ list response populates `interface-name` with the
// NDMS id verbatim instead of the kernel name (verified on Keenetic
// OS 5.x: `interface-name: "Wireguard0"` for Wireguard0 even though
// the kernel device is `nwg0`). Bootstrap caches that garbage value;
// ResolveSystemName must detect it and fall back to the dedicated
// resolver. Without this, `curl --interface Wireguard0` runs against
// a non-existent kernel device and system-tunnel monitoring reports
// connection_failed for a perfectly working tunnel.
func TestInterfaceStore_ResolveSystemName_FallbackWhenSystemNameEqualsID(t *testing.T) {
	fg := newFakeGetter()
	// Bootstrap WITH garbage interface-name (NDMS id echoed back).
	fg.SetJSON(ifaceListPath, `{
		"UsbQmi0": {"id":"UsbQmi0","interface-name":"UsbQmi0","type":"UsbQmi","state":"up","link":"up"}
	}`)
	// Resolver returns the actual kernel name.
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)

	s := NewInterfaceStore(fg, NopLogger())
	got := s.ResolveSystemName(context.Background(), "UsbQmi0")
	if got != "usb0" {
		t.Errorf("garbage SystemName==ID: want fallback to usb0, got %q", got)
	}

	// Subsequent calls memoised — only one resolver probe.
	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")
	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")
	if calls := fg.PostSystemNameCalls("UsbQmi0"); calls != 1 {
		t.Errorf("resolver must be probed once and memoised, got %d calls", calls)
	}
}

// Resolver returns object form ({"result":"nwg0"}) on some firmware.
func TestInterfaceStore_ResolveSystemName_FallbackObjectShape(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}
	}`)
	fg.SetPostSystemName("UsbQmi0", `{"result":"usb0"}`)
	s := NewInterfaceStore(fg, NopLogger())

	if got := s.ResolveSystemName(context.Background(), "UsbQmi0"); got != "usb0" {
		t.Errorf("object-form resolver: want usb0, got %q", got)
	}
}

// Regression for the production bug observed on Keenetic OS 5.x KN-1010:
// `/show/interface/` for a physical port (id="GigabitEthernet1") returns
// `interface-name: "ISP"` — the NDMS logical WAN label, not the kernel
// device. Bootstrap previously cached SystemName="ISP", and the
// trust-cache path returned "ISP" because it differs from the id and
// the simple echo-check did not catch it. SO_BINDTODEVICE("ISP") then
// failed with ENODEV when AWG-Manager tried to wire up a new tunnel.
//
// After the fix the parser drops the non-kernel-shaped value, and
// ResolveSystemName falls back to /show/interface/system-name?name=X
// which on this firmware correctly returns "eth3".
func TestInterfaceStore_ResolveSystemName_DropsNonKernelInterfaceName(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet1": {"id":"GigabitEthernet1","interface-name":"ISP","type":"GigabitEthernet","state":"up","link":"up"}
	}`)
	fg.SetPostSystemName("GigabitEthernet1", `"eth3"`)

	s := NewInterfaceStore(fg, NopLogger())
	got := s.ResolveSystemName(context.Background(), "GigabitEthernet1")
	if got != "eth3" {
		t.Errorf("non-kernel interface-name must fall back to resolver: want eth3, got %q", got)
	}

	// Cached entry should have SystemName="" after parse (filtered by the
	// shape check), then memoised to "eth3" after the resolver probe.
	iface, _ := s.Get(context.Background(), "GigabitEthernet1")
	if iface == nil || iface.SystemName != "eth3" {
		t.Errorf("after resolve+memoise: want SystemName=eth3, got %#v", iface)
	}
}

// Belt-and-suspenders: even if a lowercase-looking value slips past the
// parser shape filter (e.g. a label that happens to be lowercase), the
// kernelIfaceExists check rejects it and the resolver fallback takes over.
func TestInterfaceStore_ResolveSystemName_RejectsMissingKernelIface(t *testing.T) {
	orig := kernelIfaceExists
	kernelIfaceExists = func(name string) bool { return name == "eth3" }
	defer func() { kernelIfaceExists = orig }()

	fg := newFakeGetter()
	// interface-name="ghost0" — syntactically a kernel name, but the
	// override above says it does NOT exist in /sys/class/net.
	fg.SetJSON(ifaceListPath, `{
		"WeirdPort": {"id":"WeirdPort","interface-name":"ghost0","type":"Ethernet","state":"up"}
	}`)
	fg.SetPostSystemName("WeirdPort", `"eth3"`)

	s := NewInterfaceStore(fg, NopLogger())
	if got := s.ResolveSystemName(context.Background(), "WeirdPort"); got != "eth3" {
		t.Errorf("missing-kernel-iface must fall back to resolver: want eth3, got %q", got)
	}
}

// Unit test for the syntactic helper: kernel-style names accepted,
// NDMS-style identifiers and obvious junk rejected.
func TestLooksLikeKernelIfname(t *testing.T) {
	good := []string{"eth0", "eth3", "eth2.3", "ppp0", "wlan0", "br0", "nwg0",
		"awgm10", "lo", "tun0", "dummy0", "sit0", "ip6tnl0", "usb0", "opkgtun10"}
	for _, s := range good {
		if !looksLikeKernelIfname(s) {
			t.Errorf("looksLikeKernelIfname(%q) = false, want true", s)
		}
	}
	bad := []string{
		"",                   // empty
		"ISP",                // upper-case
		"Wireguard0",         // NDMS id
		"PPPoE0",             // NDMS id
		"GigabitEthernet1",   // 16 chars AND upper-case
		"AccessPoint",        // upper-case
		"0eth",               // starts with digit
		".eth",               // starts with punctuation
		"eth/0",              // forbidden char
		"a b",                // space
		"thisifnametoolong1", // 18 chars > IFNAMSIZ-1
	}
	for _, s := range bad {
		if looksLikeKernelIfname(s) {
			t.Errorf("looksLikeKernelIfname(%q) = true, want false", s)
		}
	}
}

// Sanity: wireToInterface drops a non-kernel `interface-name` so the
// cached SystemName is empty, which lets ResolveSystemName fall through
// to the resolver. Verifies the parse-side leg of the fix in isolation.
func TestInterfaceStore_Bootstrap_DropsNonKernelInterfaceName(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet1": {"id":"GigabitEthernet1","interface-name":"ISP","type":"GigabitEthernet","state":"up"}
	}`)
	s := NewInterfaceStore(fg, NopLogger())

	got, err := s.Get(context.Background(), "GigabitEthernet1")
	if err != nil || got == nil {
		t.Fatalf("Get: err=%v got=%v", err, got)
	}
	if got.SystemName != "" {
		t.Errorf("non-kernel interface-name must be filtered at parse: got SystemName=%q", got.SystemName)
	}
}

// === Invalidate / InvalidateAll (proactive refresh) ===

func TestInterfaceStore_InvalidateAll_RebuildsMap(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	_, _ = s.List(context.Background())

	// Replace fixture to simulate router-side change.
	fg.SetJSON(ifaceListPath, `{
		"Wireguard0": {"id":"Wireguard0","interface-name":"nwg0","type":"Wireguard","description":"renamed"}
	}`)

	s.InvalidateAll()

	got, _ := s.Get(context.Background(), "Wireguard0")
	if got == nil || got.Description != "renamed" {
		t.Errorf("InvalidateAll: want refreshed map, got %#v", got)
	}
	if got, _ := s.Get(context.Background(), "Bridge0"); got != nil {
		t.Errorf("InvalidateAll: stale Bridge0 must be removed, got %#v", got)
	}
	if calls := fg.Calls(ifaceListPath); calls != 2 {
		t.Errorf("list calls: want 2 (boot + InvalidateAll), got %d", calls)
	}
}

// === Snapshot(SnapshotLive) (F532: свежесть для решений о владении — мимо
// карты событий, которую правка описания снаружи хуком не сбрасывает) ===

func TestInterfaceStore_SnapshotLive_SeesChangeWithoutHook(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	// Кэш поднят на старом описании — как будто хука на смену описания
	// снаружи никогда не было.
	cached, _ := s.Get(context.Background(), "Wireguard0")
	if cached == nil || cached.Description != "my tunnel" {
		t.Fatalf("precondition: cached = %#v", cached)
	}

	fg.SetJSON(ifaceListPath, `{"Wireguard0":{"id":"Wireguard0","interface-name":"nwg0","type":"Wireguard","description":"csqtt-probe"}}`)
	snap, err := s.Snapshot(context.Background(), SnapshotLive)
	if err != nil {
		t.Fatalf("Snapshot: %v", err)
	}
	if got, ok := snap.Record("Wireguard0"); !ok || got.Description != "csqtt-probe" {
		t.Errorf("Snapshot: want fresh description, got %#v", got)
	}
	if again, _ := s.Get(context.Background(), "Wireguard0"); again == nil || again.Description != "csqtt-probe" {
		t.Errorf("Snapshot must patch the cache: Get = %#v", again)
	}
}

// Запись, которую кэш пропустил (потерянный хук), находится свежим списком:
// гейт владения не должен принять чужую запись за отсутствующую (F517).
func TestInterfaceStore_SnapshotLive_MissedByCacheFoundInList(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())
	_, _ = s.Get(context.Background(), "Wireguard0") // кэш поднят без OpkgTun11

	fg.SetJSON(ifaceListPath, `{"OpkgTun11":{"id":"OpkgTun11","type":"OpkgTun","description":"csqtt"}}`)
	snap, err := s.Snapshot(context.Background(), SnapshotLive)
	if err != nil {
		t.Fatal(err)
	}
	if got, ok := snap.Record("OpkgTun11"); !ok || got.Description != "csqtt" {
		t.Fatalf("want record with description csqtt, got (%#v, %v)", got, ok)
	}
}

// === Hook-side write API: OnCreated / OnDestroyed / OnLayerChanged / OnIPChanged ===

// Неизвестный id — метка «грязно», список пачки (ReconcileDirty) решает: ни
// точечного чтения, ни заглушки без Type.
func TestInterfaceStore_OnCreated_UnknownMarksDirty(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	_, _ = s.List(context.Background())
	s.OnCreated("Wireguard5")

	s.mu.RLock()
	dirty := s.dirtyAt
	s.mu.RUnlock()
	if dirty == 0 {
		t.Error("OnCreated unknown id: want dirty")
	}
	if got, _ := s.Get(context.Background(), "Wireguard5"); got != nil {
		t.Errorf("OnCreated must not insert a stub, got %#v", got)
	}
}

// ifdestroyed известного id карту не меняет — ставит «грязно»; следующий Get
// читает ОДИН список, и запись уходит по нему.
func TestOnDestroyed_KnownID_MarksDirty_NextGetListsOnce(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	_, _ = s.List(context.Background())
	bootCalls := fg.Calls(ifaceListPath)
	fg.SetJSON(ifaceListPath, `{"Bridge0":{"id":"Bridge0","type":"Bridge"}}`)

	s.OnDestroyed("Wireguard0")

	s.mu.RLock()
	_, inMap := s.byID["Wireguard0"]
	s.mu.RUnlock()
	if !inMap {
		t.Fatal("OnDestroyed изменил карту до списка")
	}
	if calls := fg.Calls(ifaceListPath); calls != bootCalls {
		t.Fatalf("OnDestroyed must not HTTP, list calls before=%d after=%d", bootCalls, calls)
	}
	if got, _ := s.Get(context.Background(), "Wireguard0"); got != nil {
		t.Errorf("после списка запись осталась: %#v", got)
	}
	if calls := fg.Calls(ifaceListPath) - bootCalls; calls != 1 {
		t.Errorf("Get после ifdestroyed: %d списков, want 1", calls)
	}
	if calls := fg.Calls("/show/interface/Wireguard0"); calls != 0 {
		t.Errorf("OnDestroyed must not probe, got %d calls", calls)
	}
}

func TestInterfaceStore_OnLayerChanged_PatchesInPlace(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())

	_, _ = s.List(context.Background())
	bootCalls := fg.Calls(ifaceListPath)

	// conf layer state passes through (NDMS state machine and our
	// ConfLayer field share semantics: "running" / "disabled" / "pending").
	s.OnLayerChanged("Wireguard0", "conf", "disabled")
	d, _ := s.GetDetails(context.Background(), "Wireguard0")
	if d == nil || d.ConfLayer != "disabled" {
		t.Errorf("conf disabled: want ConfLayer=disabled, got %#v", d)
	}

	// No HTTP for in-place patches.
	if calls := fg.Calls(ifaceListPath); calls != bootCalls {
		t.Errorf("OnLayerChanged must not HTTP, list calls before=%d after=%d", bootCalls, calls)
	}
}

// Critical regression test for the link-layer mapping bug:
// /show/interface/{name} JSON returns Link="up" / "down". NDMS hooks
// for the link layer send level=running / pending / disabled. The
// store must MAP between these — otherwise details.LinkUp() (which
// checks Link=="up") returns false even when the link is up, blocking
// the state matrix from resolving the tunnel as Running.
func TestInterfaceStore_OnLayerChanged_LinkLayerMappedToUpDown(t *testing.T) {
	fg := newFakeGetter()
	// Bootstrap with link="up" (kernel-style). After hook events the
	// field must end up as "up" or "down", never "running"/"pending".
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())
	_, _ = s.List(context.Background())

	// Initially "up" from bootstrap.
	d, _ := s.GetDetails(context.Background(), "Wireguard0")
	if !d.LinkUp() {
		t.Fatalf("after bootstrap with link=up: want LinkUp()=true, got Link=%q", d.Link)
	}

	// link=pending → mapped to Link="down" → LinkUp()=false
	s.OnLayerChanged("Wireguard0", "link", "pending")
	d, _ = s.GetDetails(context.Background(), "Wireguard0")
	if d.LinkUp() {
		t.Errorf("after link=pending: want LinkUp()=false, got Link=%q (must NOT be raw 'pending')", d.Link)
	}
	if d.Link != "down" {
		t.Errorf("after link=pending: want Link='down', got %q", d.Link)
	}

	// link=running → mapped to Link="up" → LinkUp()=true
	s.OnLayerChanged("Wireguard0", "link", "running")
	d, _ = s.GetDetails(context.Background(), "Wireguard0")
	if !d.LinkUp() {
		t.Errorf("after link=running: want LinkUp()=true, got Link=%q", d.Link)
	}
	if d.Link != "up" {
		t.Errorf("after link=running: want Link='up', got %q", d.Link)
	}

	// link=disabled → mapped to Link="down"
	s.OnLayerChanged("Wireguard0", "link", "disabled")
	d, _ = s.GetDetails(context.Background(), "Wireguard0")
	if d.LinkUp() {
		t.Errorf("after link=disabled: want LinkUp()=false, got Link=%q", d.Link)
	}
}

func TestInterfaceStore_OnLayerChanged_CtrlSetsStateAndUptime(t *testing.T) {
	fg := newFakeGetter()
	// Bootstrap snapshot: interface present but state=down (just created,
	// not running yet).
	fg.SetJSON(ifaceListPath, `{
		"OpkgTun10": {"id":"OpkgTun10","interface-name":"opkgtun10","type":"OpkgTun","state":"down","summary":{"layer":{"conf":"disabled"}}}
	}`)
	s := NewInterfaceStore(fg, NopLogger())
	_, _ = s.List(context.Background())

	// ctrl=running → State="up" + uptime clock starts.
	s.OnLayerChanged("OpkgTun10", "ctrl", "running")
	time.Sleep(10 * time.Millisecond)
	d, _ := s.GetDetails(context.Background(), "OpkgTun10")
	if d == nil || d.Uptime < 0 || d.Uptime > 1 {
		t.Errorf("after ctrl=running: want small Uptime, got %#v", d)
	}
	got, _ := s.Get(context.Background(), "OpkgTun10")
	if got == nil || got.State != "up" {
		t.Errorf("after ctrl=running: want State='up', got %#v", got)
	}

	// ctrl=disabled → State="down" + uptime=0.
	s.OnLayerChanged("OpkgTun10", "ctrl", "disabled")
	d, _ = s.GetDetails(context.Background(), "OpkgTun10")
	if d == nil || d.Uptime != 0 {
		t.Errorf("after ctrl=disabled: want Uptime=0, got %#v", d)
	}
	got, _ = s.Get(context.Background(), "OpkgTun10")
	if got == nil || got.State != "down" {
		t.Errorf("after ctrl=disabled: want State='down', got %#v", got)
	}
}

func TestInterfaceStore_OnLayerChanged_UnknownInterfaceIgnored(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())
	_, _ = s.List(context.Background())

	// Event for an interface we never saw — must not panic, must not
	// HTTP-probe to find it.
	s.OnLayerChanged("Phantom", "conf", "running")
	if got, _ := s.Get(context.Background(), "Phantom"); got != nil {
		t.Errorf("Phantom: want nil (event ignored), got %#v", got)
	}
	if calls := fg.Calls("/show/interface/Phantom"); calls != 0 {
		t.Errorf("must not probe unknown interface, got %d calls", calls)
	}
}

func TestInterfaceStore_OnIPChanged_PatchesAddressOnly(t *testing.T) {
	// OnIPChanged must NOT touch State or Connected — those are owned
	// by the ctrl layer. Состояние линка сюда больше и не приходит:
	// параметры up/connected сняты, потому что форвардер событий NDMS
	// заполняет их не всегда, а ложные "down"/"no" затирали живой
	// интерфейс и блокировали матрицу состояний.
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())
	_, _ = s.List(context.Background())
	bootCalls := fg.Calls(ifaceListPath)

	// Bootstrap baseline.
	pre, _ := s.Get(context.Background(), "Wireguard0")
	preState := pre.State
	preConnected := pre.Connected

	// Событие смены адреса не имеет права тронуть State/Connected.
	s.OnIPChanged("Wireguard0", "192.168.5.5")
	got, _ := s.Get(context.Background(), "Wireguard0")
	if got == nil {
		t.Fatalf("expected Wireguard0 still present")
	}
	if got.Address != "192.168.5.5" {
		t.Errorf("Address: want 192.168.5.5, got %q", got.Address)
	}
	if got.State != preState {
		t.Errorf("State must be preserved: was %q, became %q", preState, got.State)
	}
	if got.Connected != preConnected {
		t.Errorf("Connected must be preserved: was %q, became %q", preConnected, got.Connected)
	}

	// No HTTP.
	if calls := fg.Calls(ifaceListPath); calls != bootCalls {
		t.Errorf("OnIPChanged must not HTTP, list calls before=%d after=%d", bootCalls, calls)
	}
}

// === Concurrency ===

func TestInterfaceStore_Concurrent_ReadWrite(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, sampleIfaceList)
	s := NewInterfaceStore(fg, NopLogger())
	_, _ = s.List(context.Background())

	// Many goroutines reading and patching simultaneously. Run under
	// `go test -race` to catch any unprotected map access.
	stop := make(chan struct{})
	var wg sync.WaitGroup
	for i := 0; i < 4; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for {
				select {
				case <-stop:
					return
				default:
					_, _ = s.Get(context.Background(), "Wireguard0")
					_, _ = s.GetDetails(context.Background(), "Wireguard0")
				}
			}
		}()
	}
	for i := 0; i < 2; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for {
				select {
				case <-stop:
					return
				default:
					s.OnLayerChanged("Wireguard0", "link", "up")
					s.OnIPChanged("Wireguard0", "10.0.0.2")
				}
			}
		}()
	}
	time.Sleep(50 * time.Millisecond)
	close(stop)
	wg.Wait()
}

// === ListAll dedup ===

// dedupCaptureLogger records every Warnf/Debugf call so tests can assert
// observability of duplicate-kernel-name collisions.
type dedupCaptureLogger struct {
	mu   sync.Mutex
	msgs []string
}

func (c *dedupCaptureLogger) Warnf(format string, args ...any) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.msgs = append(c.msgs, fmt.Sprintf(format, args...))
}

func (c *dedupCaptureLogger) Debugf(format string, args ...any) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.msgs = append(c.msgs, fmt.Sprintf(format, args...))
}

// Two NDMS entries (`GigabitEthernet1` and `ISP`) both resolve to the
// same kernel ifname `eth1`. The first is fully running (ipv4: running);
// the second has ipv4: pending — a stub-like layer state. ListAll must
// dedupe to a single entry, keep the running one regardless of map
// iteration order, and warn-log the collision with both NDMS IDs plus
// the kept ID.
func TestInterfaceStore_ListAll_DeduplicatesByKernelName_UpWins(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet1": {
			"id": "GigabitEthernet1",
			"interface-name": "eth1",
			"type": "GigabitEthernet",
			"description": "real eth1",
			"state": "up",
			"summary": {"layer": {"ipv4": "running", "conf": "running"}}
		},
		"Aaa": {
			"id": "Aaa",
			"interface-name": "eth1",
			"type": "GigabitEthernet",
			"description": "stale stub",
			"state": "up",
			"summary": {"layer": {"ipv4": "pending", "conf": "running"}}
		}
	}`)
	// Заглушке нарочно меньший id: победить настоящая запись может только
	// по правилу Up, а не по порядку id (ревью F475).
	log := &dedupCaptureLogger{}
	s := NewInterfaceStore(fg, log)

	got, err := s.ListAll(context.Background())
	if err != nil {
		t.Fatalf("ListAll: %v", err)
	}
	if len(got) != 1 {
		t.Fatalf("len: want 1 (deduplicated), got %d: %+v", len(got), got)
	}
	if got[0].Name != "eth1" {
		t.Errorf("Name: want eth1, got %q", got[0].Name)
	}
	if !got[0].Up {
		t.Errorf("Up: want true (running entry must win over stub), got false")
	}
	if got[0].Label != "real eth1" {
		t.Errorf("Label: want %q (description of running entry), got %q", "real eth1", got[0].Label)
	}
	if len(log.msgs) != 1 {
		t.Fatalf("expected 1 warn-log, got %d: %v", len(log.msgs), log.msgs)
	}
	msg := log.msgs[0]
	for _, want := range []string{"duplicate", "eth1", "GigabitEthernet1", "Aaa", `kept "GigabitEthernet1"`} {
		if !strings.Contains(msg, want) {
			t.Errorf("warn missing %q: %s", want, msg)
		}
	}
}

// === LANBridgesOf ===

func TestLANBridgesOf(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"Home": {
			"id": "Home",
			"interface-name": "br0",
			"type": "Bridge",
			"state": "up",
			"address": "10.10.10.1",
			"mask": "255.255.255.0"
		},
		"Wireguard0": {
			"id": "Wireguard0",
			"interface-name": "nwg0",
			"type": "Wireguard",
			"state": "up",
			"address": "10.0.0.2",
			"mask": "255.255.255.255"
		}
	}`)
	s := NewInterfaceStore(fg, NopLogger())

	ifaces, err := s.List(context.Background())
	if err != nil {
		t.Fatalf("List: %v", err)
	}
	got := LANBridgesOf(ifaces)
	if len(got) != 1 {
		t.Fatalf("LANBridgesOf len: want 1, got %d: %+v", len(got), got)
	}
	b := got[0]
	if b.Name != "Home" {
		t.Errorf("Name: want %q, got %q", "Home", b.Name)
	}
	if b.Address != "10.10.10.1" {
		t.Errorf("Address: want %q, got %q", "10.10.10.1", b.Address)
	}
	if b.Mask != "255.255.255.0" {
		t.Errorf("Mask: want %q, got %q", "255.255.255.0", b.Mask)
	}
}

func TestLANBridgesOf_SkipsNoAddress(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"Guest": {
			"id": "Guest",
			"type": "Bridge",
			"state": "up"
		}
	}`)
	s := NewInterfaceStore(fg, NopLogger())

	ifaces, err := s.List(context.Background())
	if err != nil {
		t.Fatalf("List: %v", err)
	}
	got := LANBridgesOf(ifaces)
	if len(got) != 0 {
		t.Errorf("want 0 (bridge without address skipped), got %d: %+v", len(got), got)
	}
}

// Both candidates are fully Up; tie-break keeps the first-seen entry,
// but List() iterates a map so insertion order is undefined. Assert
// only that dedup collapses to one entry and that the collision is
// warn-logged.
func TestInterfaceStore_ListAll_DeduplicatesByKernelName_TieKeepsOne(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet1": {
			"id": "GigabitEthernet1",
			"interface-name": "eth1",
			"type": "GigabitEthernet",
			"description": "first",
			"state": "up",
			"summary": {"layer": {"ipv4": "running", "conf": "running"}}
		},
		"ISP": {
			"id": "ISP",
			"interface-name": "eth1",
			"type": "GigabitEthernet",
			"description": "second",
			"state": "up",
			"summary": {"layer": {"ipv4": "running", "conf": "running"}}
		}
	}`)
	log := &dedupCaptureLogger{}
	s := NewInterfaceStore(fg, log)

	got, err := s.ListAll(context.Background())
	if err != nil {
		t.Fatalf("ListAll: %v", err)
	}
	if len(got) != 1 {
		t.Fatalf("len: want 1 (deduplicated), got %d: %+v", len(got), got)
	}
	if got[0].Name != "eth1" {
		t.Errorf("Name: want eth1, got %q", got[0].Name)
	}
	if !got[0].Up {
		t.Errorf("Up: want true (both candidates were Up), got false")
	}
	if len(log.msgs) != 1 {
		t.Fatalf("expected 1 warn-log, got %d: %v", len(log.msgs), log.msgs)
	}
}

// Слои и link/state записи — из полного списка: summary.layer, а без него
// верхние поля записи.
func TestDetailsLive_SummaryLayer(t *testing.T) {
	g := NewFakeGetter()
	g.SetJSON(ifaceListPath, `{"OpkgTun0":{"id":"OpkgTun0","type":"OpkgTun","state":"up","link":"up","conf-layer":"running",
		"summary":{"layer":{"conf":"running","link":"running","ctrl":"running"}}}}`)
	s := NewInterfaceStore(g, NopLogger())

	d, err := s.DetailsLive(context.Background(), "OpkgTun0")
	if err != nil || d == nil {
		t.Fatalf("d=%v err=%v", d, err)
	}
	if d.ConfLayer != "running" || d.Link != "up" || d.State != "up" {
		t.Fatalf("details = %+v, want conf=running link=up state=up", d)
	}
}

func TestDetailsLive_FallbackTopLevelFields(t *testing.T) {
	g := NewFakeGetter()
	g.SetJSON(ifaceListPath, `{"OpkgTun0":{"id":"OpkgTun0","type":"OpkgTun","state":"up","link":"up","conf-layer":"running"}}`)
	s := NewInterfaceStore(g, NopLogger())

	d, err := s.DetailsLive(context.Background(), "OpkgTun0")
	if err != nil || d == nil {
		t.Fatalf("d=%v err=%v", d, err)
	}
	if d.ConfLayer != "running" || d.Link != "up" || d.State != "up" {
		t.Fatalf("details = %+v", d)
	}
}

// F473: запомненное резолвером имя переживает InvalidateAll. `interface-name`
// в ответе RCI не имя ядра (5.02: NDMS-id или подпись), и раньше каждый
// сброс (хуки ifcreated/ifdestroyed, мутации) заставлял заново спрашивать
// все интерфейсы.
func TestInterfaceStore_ResolveSystemName_MemoSurvivesInvalidateAll(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{"WifiMaster0": {"id":"WifiMaster0","interface-name":"Home","type":"WifiMaster","state":"up"}}`)
	fg.SetPostSystemName("WifiMaster0", `"ra0"`)
	s := NewInterfaceStore(fg, NopLogger())

	if got := s.ResolveSystemName(context.Background(), "WifiMaster0"); got != "ra0" {
		t.Fatalf("resolve = %q, want ra0", got)
	}
	s.InvalidateAll()
	if got := s.ResolveSystemName(context.Background(), "WifiMaster0"); got != "ra0" {
		t.Fatalf("после сброса resolve = %q, want ra0", got)
	}
	if got := fg.PostSystemNameCalls("WifiMaster0"); got != 1 {
		t.Errorf("резолвер спрошен %d раз, ждали 1 — имя потерялось при InvalidateAll", got)
	}
}

// Удалённый интерфейс забывает имя со списком без него: пересозданный под тем
// же id спрашивается заново.
func TestInterfaceStore_ResolveSystemName_ListWithoutIDForgetsMemo(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}}`)
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)
	s := NewInterfaceStore(fg, NopLogger())

	ctx := context.Background()
	_ = s.ResolveSystemName(ctx, "UsbQmi0")
	fg.SetJSON(ifaceListPath, `{}`)
	s.OnDestroyed("UsbQmi0")
	if err := s.ReconcileDirty(ctx); err != nil {
		t.Fatalf("ReconcileDirty: %v", err)
	}
	// Удалённого нет в кэше: имя не отдаётся и резолвер не спрашивается
	// (запрос по отсутствующему — E в журнале NDMS, F546).
	if got := s.ResolveSystemName(ctx, "UsbQmi0"); got != "" {
		t.Fatalf("имя пережило удаление: %q", got)
	}
	if got := fg.PostSystemNameCalls("UsbQmi0"); got != 1 {
		t.Fatalf("резолвер спрошен %d раз после удаления, ждали 1 (до удаления)", got)
	}
	// Пересоздан — резолвер спрашивается заново, а не отдаёт старый memo.
	fg.SetJSON(ifaceListPath, `{"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}}`)
	s.OnCreated("UsbQmi0")
	if err := s.ReconcileDirty(ctx); err != nil {
		t.Fatalf("ReconcileDirty: %v", err)
	}
	_ = s.ResolveSystemName(ctx, "UsbQmi0")
	if got := fg.PostSystemNameCalls("UsbQmi0"); got != 2 {
		t.Errorf("резолвер спрошен %d раз, ждали 2 — имя пережило удаление", got)
	}
}

// Список разрешает ненадёжные имена ОДНИМ пакетным POST (стенд: 22
// последовательных запроса, ~0.6 с), ListAll в резолвер не ходит (F570).
func TestInterfaceStore_ListAll_ResolvesNamesInOneBatch(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet1": {"id":"GigabitEthernet1","interface-name":"ISP","type":"GigabitEthernet","state":"up"},
		"UsbQmi0": {"id":"UsbQmi0","interface-name":"UsbQmi0","type":"UsbQmi","state":"up"},
		"WifiMaster0/AccessPoint6": {"id":"WifiMaster0/AccessPoint6","interface-name":"WifiMaster0/AccessPoint6","type":"AccessPoint","state":"down"}
	}`)
	fg.SetPostSystemName("GigabitEthernet1", `"eth3"`)
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)
	fg.SetPostSystemName("WifiMaster0/AccessPoint6", `"ra6"`)
	s := NewInterfaceStore(fg, NopLogger())

	all, err := s.ListAll(context.Background())
	if err != nil || len(all) != 3 {
		t.Fatalf("ListAll = %+v, %v", all, err)
	}
	if got := fg.BatchPostCalls(); got != 1 {
		t.Fatalf("пакетных POST %d, ждали 1", got)
	}
	for _, id := range []string{"GigabitEthernet1", "UsbQmi0", "WifiMaster0/AccessPoint6"} {
		if got := fg.PostSystemNameCalls(id); got != 1 {
			t.Errorf("%s: резолвер спрошен %d раз, ждали 1 (в пакете)", id, got)
		}
	}
	// Ответы пакета приписаны своим id, а не переставлены.
	for id, want := range map[string]string{"GigabitEthernet1": "eth3", "UsbQmi0": "usb0", "WifiMaster0/AccessPoint6": "ra6"} {
		if got := s.ResolveSystemName(context.Background(), id); got != want {
			t.Errorf("%s → %q, want %q", id, got, want)
		}
	}
	if _, err := s.ListAll(context.Background()); err != nil {
		t.Fatal(err)
	}
	if got := fg.BatchPostCalls(); got != 1 {
		t.Errorf("повторный ListAll снова пошёл в резолвер: пакетов %d", got)
	}
}

// ListWAN берёт имена из памяти: PPPoE0 и GigabitEthernet1 — от резолвера
// вслед за списком (F570), Bridge0 — из таблицы классов. Имя PPPoE0 не
// угадывается по номеру: в поле это оказался ppp1 (#1166, F785).
func TestInterfaceStore_ListWAN_NamesFromMemory(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"PPPoE0": {"id":"PPPoE0","interface-name":"PPPoE0","type":"PPPoE","state":"up","security-level":"public"},
		"GigabitEthernet1": {"id":"GigabitEthernet1","interface-name":"ISP","type":"GigabitEthernet","state":"up","security-level":"public"},
		"Bridge0": {"id":"Bridge0","interface-name":"Home","type":"Bridge","state":"up","security-level":"private"}
	}`)
	fg.SetPostSystemName("GigabitEthernet1", `"eth3"`)
	fg.SetPostSystemName("PPPoE0", `"ppp1"`)
	s := NewInterfaceStore(fg, NopLogger())

	for i := 0; i < 2; i++ {
		got, err := s.ListWAN(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		names := map[string]bool{}
		for _, w := range got {
			names[w.Name] = true
		}
		if len(got) != 2 || !names["ppp1"] || !names["eth3"] {
			t.Fatalf("вызов %d: ListWAN = %+v, want ppp1 и eth3", i, got)
		}
	}
	for _, id := range []string{"GigabitEthernet1", "PPPoE0"} {
		if got := fg.PostSystemNameCalls(id); got != 1 {
			t.Errorf("%s спрошен %d раз, ждали 1 (вслед за списком)", id, got)
		}
	}
	if got := fg.PostSystemNameCalls("Bridge0"); got != 0 {
		t.Errorf("Bridge0 спрошен %d раз — имя класса из таблицы", got)
	}
}

// Имя интерфейса, пропавшего из списка, забывается на InvalidateAll —
// ifdestroyed мог потеряться.
func TestInterfaceStore_InvalidateAll_ForgetsVanishedMemo(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}}`)
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)
	s := NewInterfaceStore(fg, NopLogger())

	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")
	fg.SetJSON(ifaceListPath, `{}`)
	s.InvalidateAll()
	fg.SetJSON(ifaceListPath, `{"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up"}}`)
	s.InvalidateAll()
	_ = s.ResolveSystemName(context.Background(), "UsbQmi0")
	if got := fg.PostSystemNameCalls("UsbQmi0"); got != 2 {
		t.Errorf("резолвер спрошен %d раз, ждали 2 — имя пропавшего интерфейса пережило сброс", got)
	}
}

// Имя не запоминается для интерфейса, которого нет в сторе (ifdestroyed
// пришёл, пока летел запрос резолвера).
func TestInterfaceStore_RememberSystemName_SkipsUnknownID(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{}`)
	s := NewInterfaceStore(fg, NopLogger())
	if err := s.ensureBootstrap(context.Background()); err != nil {
		t.Fatal(err)
	}
	s.rememberSystemName("Wireguard9", "nwg9")
	if got := s.sysNames["Wireguard9"]; got != "" {
		t.Errorf("имя %q запомнено для отсутствующего интерфейса", got)
	}
}

// F473, стенд: порты коммутатора лежат в списке под ключами "0".."4", а их id
// — `GigabitEthernet0/0`… Стор обязан индексировать по id записи, иначе
// запись порта не находится по своему id.
func TestInterfaceStore_PortsKeyedByRecordID(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet0": {"id":"GigabitEthernet0","interface-name":"GigabitEthernet0","type":"GigabitEthernet","state":"up"},
		"1": {"id":"GigabitEthernet0/0","interface-name":"1","type":"Port","state":"up"},
		"2": {"id":"GigabitEthernet0/1","interface-name":"2","type":"Port","state":"down"}
	}`)
	fg.SetPostSystemName("GigabitEthernet0", `"eth2"`)
	fg.SetPostSystemName("GigabitEthernet0/0", `"eth2"`)
	fg.SetPostSystemName("GigabitEthernet0/1", `"eth2"`)
	s := NewInterfaceStore(fg, NopLogger())

	if got, err := s.Get(context.Background(), "GigabitEthernet0/0"); err != nil || got == nil {
		t.Fatalf("Get(GigabitEthernet0/0) = %v, %v — порт не найден по своему id", got, err)
	}
	// Порты резолвер вслед за списком не спрашивает: своего устройства ядра
	// у них нет (ListAll их пропускает), читателей имени порта нет (F570).
	_ = s.ResolveSystemName(context.Background(), "GigabitEthernet0/1")
	_ = s.ResolveSystemName(context.Background(), "GigabitEthernet0/1")
	for _, id := range []string{"GigabitEthernet0/0", "GigabitEthernet0/1"} {
		if got := fg.PostSystemNameCalls(id); got != 0 {
			t.Errorf("%s спрошен %d раз, ждали 0", id, got)
		}
	}
	if got := fg.PostSystemNameCalls("GigabitEthernet0"); got != 1 {
		t.Errorf("GigabitEthernet0 спрошен %d раз, ждали 1", got)
	}
}

// F475, стенд 5.02.A.11: WAN `GigabitEthernet1` (public) и его порт
// `GigabitEthernet1/0` (Port, без security-level) резолвятся в один eth3,
// оба не подняты (WAN — PPPoE поверх). Ничья решалась порядком обхода map,
// и eth3 то был public, то нет — WAN пропадал из списков привязки sing-box.
// WifiMaster0 (без security-level) и его AccessPoint0 (public) делят ra0.
// Результат обязан быть одним и тем же на каждом вызове.
func TestInterfaceStore_ListAll_DedupDeterministic(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"GigabitEthernet1": {"id":"GigabitEthernet1","interface-name":"ISP","type":"GigabitEthernet","description":"Broadband connection","state":"up","security-level":"public","summary":{"layer":{"ipv4":"pending"}}},
		"0": {"id":"GigabitEthernet1/0","interface-name":"0","type":"Port"},
		"WifiMaster0": {"id":"WifiMaster0","interface-name":"WifiMaster0","type":"WifiMaster","state":"up"},
		"WifiMaster0/AccessPoint0": {"id":"WifiMaster0/AccessPoint0","interface-name":"WifiMaster0/AccessPoint0","type":"AccessPoint","description":"Wi-Fi access point","state":"down","security-level":"public"},
		"UsbLte0": {"id":"UsbLte0","type":"UsbLte","description":"первый"},
		"UsbLte0/Sub": {"id":"UsbLte0/Sub","type":"UsbLte","description":"второй"}
	}`)
	fg.SetPostSystemName("UsbLte0", `"usb0"`)
	fg.SetPostSystemName("UsbLte0/Sub", `"usb0"`)
	fg.SetPostSystemName("GigabitEthernet1", `"eth3"`)
	fg.SetPostSystemName("GigabitEthernet1/0", `"eth3"`)
	fg.SetPostSystemName("WifiMaster0", `"ra0"`)
	fg.SetPostSystemName("WifiMaster0/AccessPoint0", `"ra0"`)
	s := NewInterfaceStore(fg, NopLogger())

	for i := 0; i < 20; i++ {
		all, err := s.ListAll(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		got := map[string]ndms.AllInterface{}
		for _, a := range all {
			got[a.Name] = a
		}
		if e := got["eth3"]; e.SecurityLevel != "public" || e.Type != "GigabitEthernet" {
			t.Fatalf("вызов %d: eth3 = %+v, ждали WAN GigabitEthernet public", i, e)
		}
		if r := got["ra0"]; r.SecurityLevel != "public" || r.Type != "AccessPoint" {
			t.Fatalf("вызов %d: ra0 = %+v, ждали AccessPoint public", i, r)
		}
		// Полная ничья (оба не подняты, без security-level) — меньший id.
		if u := got["usb0"]; u.Label != "первый" {
			t.Fatalf("вызов %d: usb0 = %+v, ждали запись UsbLte0", i, u)
		}
	}
	if got := fg.PostSystemNameCalls("GigabitEthernet1/0"); got != 0 {
		t.Errorf("порт резолвится в ListAll (%d раз) — его там быть не должно", got)
	}
}

// Имена ядра из ResolveSystemName: `interface-name` из списка (byID.SystemName) сам по себе резолвером не
// подтверждён, поэтому проходит ту же проверку kernelIfaceExists, что и
// trustedSystemName — устройства нет ни у одного из трёх, все идут в один
// пакетный запрос; итог резолвера (s.sysNames) кэшируется и трудится дальше
// даже без живого устройства (карте нужно имя, а не живость) — повтор в
// резолвер не ходит.
func TestInterfaceStore_ResolveSystemName_CachedOrOneBatch(t *testing.T) {
	orig := kernelIfaceExists
	kernelIfaceExists = func(string) bool { return false } // устройств нет
	defer func() { kernelIfaceExists = orig }()

	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"UsbLte0": {"id":"UsbLte0","interface-name":"usb0","type":"UsbLte","state":"down"},
		"UsbLte1": {"id":"UsbLte1","interface-name":"UsbLte1","type":"UsbLte","state":"down"},
		"UsbLte2": {"id":"UsbLte2","interface-name":"UsbLte2","type":"UsbLte","state":"down"}
	}`)
	fg.SetPostSystemName("UsbLte0", `"usb0"`)
	fg.SetPostSystemName("UsbLte1", `"usb1"`)
	fg.SetPostSystemName("UsbLte2", `"usb2"`)
	s := NewInterfaceStore(fg, NopLogger())
	ids := []string{"UsbLte0", "UsbLte1", "UsbLte2"}
	want := map[string]string{"UsbLte0": "usb0", "UsbLte1": "usb1", "UsbLte2": "usb2"}

	for round := 1; round <= 2; round++ {
		got := map[string]string{}
		for _, id := range ids {
			got[id] = s.ResolveSystemName(context.Background(), id)
		}
		if fmt.Sprint(got) != fmt.Sprint(want) {
			t.Fatalf("круг %d: %v, want %v", round, got, want)
		}
		if n := fg.BatchPostCalls(); n != 1 {
			t.Fatalf("круг %d: пакетных POST %d, ждали 1", round, n)
		}
		for _, id := range ids {
			// UsbLte0 тоже без device — его byID-имя "usb0" не резолвером
			// подтверждено, поэтому и оно должно уйти в пакет один раз, а не
			// быть взято из списка вслепую.
			if n := fg.PostSystemNameCalls(id); n != 1 {
				t.Fatalf("круг %d: %s спрошен %d раз, ждали 1", round, id, n)
			}
		}
	}
}

// ResolveSystemName: byID.SystemName, прошедший синтаксическую форму
// (looksLikeKernelIfname), но не kernelIfaceExists — НЕ берётся из кэша, а
// уходит в резолвер (защита от лейбла NDMS, похожего на имя ядра, на 5.02).
func TestInterfaceStore_ResolveSystemName_ByIDNameFailsExistenceCheck(t *testing.T) {
	orig := kernelIfaceExists
	kernelIfaceExists = func(string) bool { return false }
	defer func() { kernelIfaceExists = orig }()

	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"UsbLte0": {"id":"UsbLte0","interface-name":"usb0","type":"UsbLte","state":"down"}
	}`)
	fg.SetPostSystemName("UsbLte0", `"usb0"`)
	s := NewInterfaceStore(fg, NopLogger())

	got := s.ResolveSystemName(context.Background(), "UsbLte0")
	if got != "usb0" {
		t.Fatalf("got %v, want usb0 через резолвер", got)
	}
	if n := fg.PostSystemNameCalls("UsbLte0"); n != 1 {
		t.Fatalf("byID-имя взято из кэша без проверки существования: резолвер спрошен %d раз, ждали 1", n)
	}
}

// UnnamedIDs — только те, кому резолвер не ответил. Пустой ответ — ответ
// (имени у записи нет), порт своего устройства не имеет, класс из таблицы
// ndms.KernelName назван номером записи.
func TestInterfaceStore_UnnamedIDs(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"OpenVPN0": {"id":"OpenVPN0","type":"OpenVPN","state":"up"},
		"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"down"},
		"Wireguard0": {"id":"Wireguard0","type":"Wireguard","state":"up"},
		"GigabitEthernet0/0": {"id":"GigabitEthernet0/0","type":"Port","state":"up"}
	}`)
	// Резолвер не отвечает никому (ответа в фейке нет — ошибка); пустой ответ
	// для UsbQmi0 кладётся напрямую.
	s := NewInterfaceStore(fg, NopLogger())
	if _, err := s.List(context.Background()); err != nil {
		t.Fatal(err)
	}
	s.rememberSystemName("UsbQmi0", "")

	got, err := s.UnnamedIDs(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if fmt.Sprint(got) != "[OpenVPN0]" {
		t.Fatalf("UnnamedIDs = %v, want [OpenVPN0]", got)
	}
}

// Две публичные записи NDMS с одним именем ядра: в модель WAN (ключ — имя
// ядра) уходит одна и всегда та же — поднятая, а не случайная по обходу map.
func TestInterfaceStore_ListWAN_DedupesByKernelName(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"UsbLte0": {"id":"UsbLte0","type":"UsbLte","state":"down","security-level":"public"},
		"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"up","summary":{"layer":{"ipv4":"running"}},"security-level":"public"}
	}`)
	fg.SetPostSystemName("UsbLte0", `"usb0"`)
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)
	s := NewInterfaceStore(fg, NopLogger())

	for i := 0; i < 20; i++ {
		got, err := s.ListWAN(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if len(got) != 1 || got[0].ID != "UsbQmi0" || !got[0].Up {
			t.Fatalf("вызов %d: ListWAN = %+v, want одну запись UsbQmi0 up", i, got)
		}
	}
}

// Запись, чьего имени ядра не знает никто (резолвер не ответил), в список
// WAN не попадает: под пустым ключом модели она была бы недостижима для хуков.
// При равных Up из дублей остаётся меньший id; результат отсортирован по имени.
func TestInterfaceStore_ListWAN_SkipsNamelessAndOrders(t *testing.T) {
	fg := newFakeGetter()
	fg.SetJSON(ifaceListPath, `{
		"PPPoE0": {"id":"PPPoE0","type":"PPPoE","state":"up","security-level":"public"},
		"UsbQmi1": {"id":"UsbQmi1","type":"UsbQmi","state":"down","security-level":"public"},
		"UsbQmi0": {"id":"UsbQmi0","type":"UsbQmi","state":"down","security-level":"public"},
		"GigabitEthernet1": {"id":"GigabitEthernet1","type":"GigabitEthernet","state":"up","security-level":"public"}
	}`)
	// PPPoE0 резолверу не известен: в пакете его ответ пуст.
	fg.SetPostSystemName("PPPoE0", `""`)
	fg.SetPostSystemName("UsbQmi0", `"usb0"`)
	fg.SetPostSystemName("UsbQmi1", `"usb0"`)
	fg.SetPostSystemName("GigabitEthernet1", `"eth3"`)
	s := NewInterfaceStore(fg, NopLogger())

	got, err := s.ListWAN(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || got[0].Name != "eth3" || got[1].Name != "usb0" || got[1].ID != "UsbQmi0" {
		t.Fatalf("ListWAN = %+v, want eth3 и usb0(UsbQmi0), без PPPoE0", got)
	}
}
