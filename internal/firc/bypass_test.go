package firc

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

func TestVoWiFiDefaultBypassSyncAndNetfilter(t *testing.T) {
	st := newFakeIptablesState()
	SetExtIptablesRunner(st.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()
	defer InvalidateOutputRoutingCache()

	origDetectWAN := detectFircWANInterfacesFn
	detectFircWANInterfacesFn = func() []string { return []string{"eth3"} }
	defer func() { detectFircWANInterfacesFn = origDetectWAN }()

	dir := t.TempDir()
	op := NewOperator(Options{
		ConfigDir:   dir,
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})

	// 1. Fresh LoadExtConfig starts inactive with nil bypass slices and survives unrelated offline saves until Start().
	ext := op.LoadExtConfig()
	if ext.BypassConfigured || ext.BypassPresets != nil || ext.BypassExtraPorts != nil || ext.BypassExtraSubnets != nil || ext.BypassDomains != nil {
		t.Fatalf("expected unconfigured LoadExtConfig with nil bypass slices, got %+v", ext)
	}
	ext.GlobalTarget = "iface:tunvless0"
	staged, err := op.StageExtConfigOffline(context.Background(), ext)
	if err != nil {
		t.Fatalf("StageExtConfigOffline unrelated field: %v", err)
	}
	if staged.BypassConfigured || op.LoadExtConfig().BypassConfigured {
		t.Fatalf("expected StageExtConfigOffline round-trip to keep BypassConfigured=false, got staged=%+v loaded=%+v", staged, op.LoadExtConfig())
	}
	op.ensureDefaultBypassExtConfig()
	extAfterStart := op.LoadExtConfig()
	if !extAfterStart.BypassConfigured || !equalStringSlices(extAfterStart.BypassPresets, []string{"vowifi"}) {
		t.Fatalf("expected ensureDefaultBypassExtConfig to initialize [vowifi], got %+v", extAfterStart)
	}

	// 2. syncGroupsWithExtWithWG orders KeenDNS -> VoWiFi (c100d003, noFakeip) -> Global (c100d002) -> user groups.
	extWithAll := ExtConfig{
		GlobalTarget:     "iface:tunvless0",
		KeenDNSCloud:     KeenDNSCloudConfig{Enabled: true, Interfaces: []string{"tunvless0"}},
		BypassConfigured: true,
		BypassPresets:    []string{"vowifi"},
	}
	userGroup := Group{
		ID:        "11112222",
		Name:      "All",
		Interface: GroupInterface{"tunvless0"},
		Enable:    true,
		Rules:     []Rule{{ID: "r1", Type: "subnet", Rule: "0.0.0.0/0", Enable: true}},
	}
	synced, changed, _ := syncGroupsWithExtWithWG([]Group{userGroup}, extWithAll, nil, false, nil)
	if !changed || len(synced) != 4 {
		t.Fatalf("expected changed=true and 4 groups (KeenDNS + VoWiFi + Global + All), got changed=%v len=%d", changed, len(synced))
	}
	if synced[0].ID != KeenDNSGroupID || synced[1].ID != VoWiFiGroupID || synced[2].ID != globalGroupID || synced[3].ID != "11112222" {
		t.Fatalf("unexpected group order: [%s, %s, %s, %s]", synced[0].ID, synced[1].ID, synced[2].ID, synced[3].ID)
	}
	vo := synced[1]
	if vo.Resolve.Tunnel == nil || *vo.Resolve.Tunnel || !vo.Resolve.NoFakeIP {
		t.Fatalf("expected VoWiFi Resolve{Tunnel:false, NoFakeIP:true}, got %+v", vo.Resolve)
	}
	if !equalStringSlices([]string(vo.Interface), []string{"eth3"}) {
		t.Fatalf("expected VoWiFi interface [eth3], got %v", vo.Interface)
	}
	// Second sync pass must be a no-op (pointer Tunnel must not cause false-positive diff).
	if _, again, _ := syncGroupsWithExtWithWG(synced, extWithAll, nil, false, nil); again {
		t.Fatal("expected second syncGroupsWithExtWithWG pass to report changed=false")
	}

	// 3. Reconcile FEXT_BYPASS at mangle PREROUTING 1 with existing unrelated rule before it.
	st.mu.Lock()
	st.mangleChain["PREROUTING"] = []string{"-j _NDM_PREROUTING"}
	st.mu.Unlock()
	if err := reconcileBypassNetfilter(context.Background(), ExtConfig{
		BypassConfigured:   true,
		BypassPresets:      []string{"vowifi", "ntp"},
		BypassExtraPorts:   []string{"udp:1194", "8000-8010 TCP"},
		BypassExtraSubnets: []string{"10.99.0.5", "192.168.50.0/24"},
	}); err != nil {
		t.Fatalf("reconcileBypassNetfilter: %v", err)
	}
	st.mu.Lock()
	pre := append([]string(nil), st.mangleChain["PREROUTING"]...)
	bypass := append([]string(nil), st.mangleChain["FEXT_BYPASS"]...)
	st.mu.Unlock()
	if len(pre) == 0 || pre[0] != "-j FEXT_BYPASS" {
		t.Fatalf("expected -j FEXT_BYPASS at mangle PREROUTING 1, got %v", pre)
	}
	wantBypass := []string{
		"-m connmark --mark 0x40000000/0x40ff0000 -j CONNMARK --restore-mark --nfmask 0x40ff0000 --ctmask 0x40ff0000",
		"-m mark --mark 0x40000000/0x40ff0000 -j RETURN",
		"-m conntrack --ctdir REPLY -j RETURN",
		"-d 10.99.0.5/32 -j MARK --set-xmark 0x40000000/0x40ff0000",
		"-d 192.168.50.0/24 -j MARK --set-xmark 0x40000000/0x40ff0000",
		"-p udp -m multiport --dports 123,500,1194,4500 -j MARK --set-xmark 0x40000000/0x40ff0000",
		"-p tcp -m multiport --dports 8000:8010 -j MARK --set-xmark 0x40000000/0x40ff0000",
		"-m mark --mark 0x40000000/0x40ff0000 -j CONNMARK --save-mark --nfmask 0x40ff0000 --ctmask 0x40ff0000",
	}
	if !equalStringSlices(bypass, wantBypass) {
		t.Fatalf("FEXT_BYPASS mismatch:\ngot:  %v\nwant: %v", bypass, wantBypass)
	}

	// 4. Disabling all bypass presets & rules removes -j FEXT_BYPASS and VoWiFiGroupID.
	disabledExt := ExtConfig{
		GlobalTarget:     extWithAll.GlobalTarget,
		KeenDNSCloud:     extWithAll.KeenDNSCloud,
		BypassConfigured: true,
		BypassPresets:    []string{},
		BypassDomains:    []string{},
	}
	if err := reconcileBypassNetfilter(context.Background(), disabledExt); err != nil {
		t.Fatalf("disable reconcileBypassNetfilter: %v", err)
	}
	st.mu.Lock()
	preAfter := append([]string(nil), st.mangleChain["PREROUTING"]...)
	bypassAfter := append([]string(nil), st.mangleChain["FEXT_BYPASS"]...)
	st.mu.Unlock()
	if equalStringSlices(preAfter, pre) || (len(preAfter) > 0 && preAfter[0] == "-j FEXT_BYPASS") {
		t.Fatalf("expected FEXT_BYPASS removed from PREROUTING, got %v", preAfter)
	}
	if len(bypassAfter) != 0 {
		t.Fatalf("expected FEXT_BYPASS flushed, got %v", bypassAfter)
	}
	syncedOff, changedOff, _ := syncGroupsWithExtWithWG(synced, disabledExt, nil, false, nil)
	if !changedOff || len(syncedOff) != 3 || syncedOff[1].ID != globalGroupID || syncedOff[2].ID != "11112222" {
		t.Fatalf("expected VoWiFiGroupID removed when bypass disabled, got %+v", syncedOff)
	}
}

func TestValidateAndPreserveExtBypassConfig(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{
		ConfigDir:   dir,
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })
	ctx := context.Background()

	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured: true,
		BypassExtraPorts: []string{"99999 UDP"},
	}); !errors.Is(err, ErrInvalidBypassConfig) {
		t.Fatalf("expected ErrInvalidBypassConfig for invalid port, got %v", err)
	}
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured:   true,
		BypassExtraSubnets: []string{"2001:db8::/32"},
	}); !errors.Is(err, ErrInvalidBypassConfig) {
		t.Fatalf("expected ErrInvalidBypassConfig for IPv6 subnet, got %v", err)
	}
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured:   true,
		BypassExtraSubnets: []string{"::ffff:192.0.2.0/120"},
	}); !errors.Is(err, ErrInvalidBypassConfig) {
		t.Fatalf("expected ErrInvalidBypassConfig for IPv4-mapped IPv6 CIDR, got %v", err)
	}
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured:   true,
		BypassExtraSubnets: []string{"::ffff:192.0.2.1"},
	}); !errors.Is(err, ErrInvalidBypassConfig) {
		t.Fatalf("expected ErrInvalidBypassConfig for IPv4-mapped IPv6 address, got %v", err)
	}
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured:   true,
		BypassExtraSubnets: []string{"0.0.0.0/0"},
	}); !errors.Is(err, ErrInvalidBypassConfig) {
		t.Fatalf("expected ErrInvalidBypassConfig for 0.0.0.0/0 subnet, got %v", err)
	}
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured: true,
		BypassDomains:    []string{"not a valid domain"},
	}); !errors.Is(err, ErrInvalidBypassConfig) {
		t.Fatalf("expected ErrInvalidBypassConfig for invalid domain, got %v", err)
	}

	saved, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured:   true,
		BypassPresets:      []string{"vowifi", "l2tp"},
		BypassExtraPorts:   []string{"1701 UDP"},
		BypassExtraSubnets: []string{"1.2.3.4"},
		BypassDomains:      []string{".ims.mnc001.example.com"},
	})
	if err != nil {
		t.Fatalf("ApplyExtConfig valid bypass: %v", err)
	}
	if !equalStringSlices(saved.BypassPresets, []string{"vowifi", "l2tp"}) ||
		!equalStringSlices(saved.BypassExtraPorts, []string{"1701 UDP"}) ||
		!equalStringSlices(saved.BypassExtraSubnets, []string{"1.2.3.4/32"}) ||
		!equalStringSlices(saved.BypassDomains, []string{"ims.mnc001.example.com"}) {
		t.Fatalf("unexpected normalized bypass fields: %+v", saved)
	}

	// Caller omitting Bypass* fields preserves saved bypass config.
	preserved, err := op.ApplyExtConfig(ctx, ExtConfig{
		ProxyGroups: []ProxyGroup{{ID: "pg1", Name: "PG1", Interfaces: []string{"nwg0"}}},
	})
	if err != nil {
		t.Fatalf("ApplyExtConfig omitting bypass fields: %v", err)
	}
	if !equalStringSlices(preserved.BypassPresets, []string{"vowifi", "l2tp"}) ||
		!equalStringSlices(preserved.BypassExtraPorts, []string{"1701 UDP"}) ||
		!equalStringSlices(preserved.BypassExtraSubnets, []string{"1.2.3.4/32"}) ||
		!equalStringSlices(preserved.BypassDomains, []string{"ims.mnc001.example.com"}) {
		t.Fatalf("expected omitted bypass fields preserved, got %+v", preserved)
	}

	// Verify transactional rollback of bypass config, groups.yaml, runtime groups, AND netfilter (with prevExt).
	var mockMu sync.Mutex
	mockGroups := []Group{buildVoWiFiGroup([]string{"eth3"}, collectBypassDomains(preserved))}
	if err := op.SaveGroupsFile(mockGroups); err != nil {
		t.Fatalf("SaveGroupsFile seed: %v", err)
	}
	mockSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodGet && (r.URL.Path == "/api/v1/system" || r.URL.Path == "/api/v1/system/netfilter"):
			_, _ = w.Write([]byte(`{"ok":true}`))
		case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/api/v1/groups"):
			mockMu.Lock()
			payload, _ := json.Marshal(map[string]any{"groups": mockGroups})
			mockMu.Unlock()
			_, _ = w.Write(payload)
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/groups":
			var body struct {
				Groups []Group `json:"groups"`
			}
			_ = json.NewDecoder(r.Body).Decode(&body)
			mockMu.Lock()
			mockGroups = cloneGroups(body.Groups)
			payload, _ := json.Marshal(map[string]any{"groups": mockGroups})
			mockMu.Unlock()
			_, _ = w.Write(payload)
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer mockSrv.Close()
	op.SetClient(NewHTTPClient(mockSrv.URL, mockSrv.Client()))

	var nfHistory []ExtConfig
	op.SetNetfilterStrictHook(func(_ context.Context, ext ExtConfig, _ []Group) error {
		nfHistory = append(nfHistory, ext)
		if len(ext.BypassPresets) == 0 {
			return errors.New("mock netfilter apply error")
		}
		return nil
	})
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured: true,
		BypassPresets:    []string{},
	}); err == nil {
		t.Fatal("expected ApplyExtConfig to fail when ReconcileExt netfilter fails (changed=true)")
	}
	if op.IsRecoveryRequired() {
		t.Fatal("expected clean rollback without recovery_required")
	}
	rolledBack := op.LoadExtConfig()
	if !equalStringSlices(rolledBack.BypassPresets, []string{"vowifi", "l2tp"}) ||
		!equalStringSlices(rolledBack.BypassExtraSubnets, []string{"1.2.3.4/32"}) {
		t.Fatalf("expected awgm-ext.json bypass rolled back on ReconcileExt failure, got %+v", rolledBack)
	}
	diskGrps, err := op.LoadGroupsFile()
	if err != nil || len(diskGrps) != 1 || diskGrps[0].ID != VoWiFiGroupID {
		t.Fatalf("expected groups.yaml rolled back to VoWiFiGroupID, got err=%v groups=%+v", err, diskGrps)
	}
	mockMu.Lock()
	rtLen := len(mockGroups)
	mockMu.Unlock()
	if rtLen != 1 || mockGroups[0].ID != VoWiFiGroupID {
		t.Fatalf("expected live fircd groups rolled back to VoWiFiGroupID, got %+v", mockGroups)
	}
	if len(nfHistory) < 2 || !equalStringSlices(nfHistory[len(nfHistory)-1].BypassPresets, []string{"vowifi", "l2tp"}) {
		t.Fatalf("expected netfilter rollback hook called with prevExt presets [vowifi l2tp], got %+v", nfHistory)
	}

	// Verify changed=false rollback when only BypassExtraPorts changes and netfilter fails.
	nfHistory = nil
	op.SetNetfilterStrictHook(func(_ context.Context, ext ExtConfig, _ []Group) error {
		nfHistory = append(nfHistory, ext)
		if equalStringSlices(ext.BypassExtraPorts, []string{"9998 UDP"}) {
			return errors.New("mock extra port iptables failure")
		}
		return nil
	})
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		ProxyGroups:        preserved.ProxyGroups,
		BypassConfigured:   true,
		BypassPresets:      []string{"vowifi", "l2tp"},
		BypassExtraPorts:   []string{"9998 UDP"},
		BypassExtraSubnets: []string{"1.2.3.4"},
		BypassDomains:      []string{"ims.mnc001.example.com"},
	}); err == nil {
		t.Fatal("expected ApplyExtConfig to fail when changed=false netfilter fails")
	}
	if op.IsRecoveryRequired() {
		t.Fatal("expected clean changed=false rollback without recovery_required")
	}
	rolledBack2 := op.LoadExtConfig()
	if !equalStringSlices(rolledBack2.BypassExtraPorts, []string{"1701 UDP"}) {
		t.Fatalf("expected BypassExtraPorts rolled back to [1701 UDP], got %+v", rolledBack2)
	}
	if len(nfHistory) < 2 || !equalStringSlices(nfHistory[len(nfHistory)-1].BypassExtraPorts, []string{"1701 UDP"}) {
		t.Fatalf("expected netfilter rollback hook called with prevExt [1701 UDP], got %+v", nfHistory)
	}

	// Verify second netfilter reconcile failure in reconcileExtLockedWithRollback also restores prevGroups
	// on disk, runtime fircd, and netfilter rollback hook when groups were modified in the same transaction.
	var callNum int
	var rbGroups [][]Group
	op.SetNetfilterStrictHook(func(_ context.Context, ext ExtConfig, groups []Group) error {
		callNum++
		rbGroups = append(rbGroups, cloneGroups(groups))
		if callNum == 2 {
			return errors.New("mock second netfilter reconcile error")
		}
		return nil
	})
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		BypassConfigured:   true,
		BypassPresets:      []string{},
		BypassExtraPorts:   []string{"1701 UDP"},
		BypassExtraSubnets: []string{"1.2.3.4"},
		BypassDomains:      []string{"ims.mnc001.example.com"},
	}); err == nil {
		t.Fatal("expected ApplyExtConfig to fail on second netfilter reconcile failure")
	}
	if op.IsRecoveryRequired() {
		t.Fatal("expected clean rollback on second netfilter failure without recovery_required")
	}
	rolledBack3 := op.LoadExtConfig()
	if !equalStringSlices(rolledBack3.BypassPresets, []string{"vowifi", "l2tp"}) {
		t.Fatalf("expected BypassPresets rolled back to [vowifi l2tp], got %+v", rolledBack3)
	}
	diskGrps3, err := op.LoadGroupsFile()
	if err != nil || len(diskGrps3) != 1 || diskGrps3[0].ID != VoWiFiGroupID {
		t.Fatalf("expected groups.yaml restored to prevGroups [VoWiFiGroupID], got err=%v groups=%+v", err, diskGrps3)
	}
	mockMu.Lock()
	rtCopy := cloneGroups(mockGroups)
	mockMu.Unlock()
	if len(rtCopy) != 1 || rtCopy[0].ID != VoWiFiGroupID {
		t.Fatalf("expected live fircd groups restored to [VoWiFiGroupID], got %+v", rtCopy)
	}
	lastNFGroups := rbGroups[len(rbGroups)-1]
	if len(lastNFGroups) != 1 || lastNFGroups[0].ID != VoWiFiGroupID {
		t.Fatalf("expected ReconcileExtNetfilterStrict rollback called with prevGroups [VoWiFiGroupID], got %+v", lastNFGroups)
	}

	// Verify combined ExtConfig mutation (bypass + ServerRouting + GlobalTarget + ProxyGroups.Check)
	// rolls back all fields in awgm-ext.json when netfilter fails, AND non-bypass ServerRouting netfilter
	// failure also rolls back awgm-ext.json.
	beforeCombined := op.LoadExtConfig()
	op.SetNetfilterStrictHook(func(_ context.Context, ext ExtConfig, _ []Group) error {
		if ext.GlobalTarget == "iface:nwg9" || len(ext.ServerRouting.EnabledServers) > 0 {
			return errors.New("mock combined netfilter failure")
		}
		return nil
	})
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		GlobalTarget: "iface:nwg9",
		ProxyGroups: []ProxyGroup{{
			ID:         preserved.ProxyGroups[0].ID,
			Name:       "RenamedPG",
			Interfaces: preserved.ProxyGroups[0].Interfaces,
			Check:      &GroupCheck{Mode: "url", URL: "https://example.com/204"},
		}},
		ServerRouting: ServerRoutingConfig{
			EnabledServers: []string{"awg_server"},
			AwgServer:      true,
		},
		BypassConfigured: true,
		BypassPresets:    []string{"vowifi"},
	}); err == nil {
		t.Fatal("expected combined ApplyExtConfig to fail on netfilter error")
	}
	afterCombined := op.LoadExtConfig()
	if afterCombined.GlobalTarget != beforeCombined.GlobalTarget ||
		len(afterCombined.ServerRouting.EnabledServers) != 0 ||
		afterCombined.ProxyGroups[0].Name != beforeCombined.ProxyGroups[0].Name ||
		!equalStringSlices(afterCombined.BypassPresets, beforeCombined.BypassPresets) {
		t.Fatalf("expected full ExtConfig rollback on combined failure, got %+v vs prev %+v", afterCombined, beforeCombined)
	}

	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		ProxyGroups:        beforeCombined.ProxyGroups,
		ServerRouting:      ServerRoutingConfig{EnabledServers: []string{"awg_server"}, AwgServer: true},
		BypassConfigured:   true,
		BypassPresets:      beforeCombined.BypassPresets,
		BypassExtraPorts:   beforeCombined.BypassExtraPorts,
		BypassExtraSubnets: beforeCombined.BypassExtraSubnets,
		BypassDomains:      beforeCombined.BypassDomains,
	}); err == nil {
		t.Fatal("expected non-bypass ServerRouting netfilter failure to return error")
	}
	if got := op.LoadExtConfig(); len(got.ServerRouting.EnabledServers) != 0 {
		t.Fatalf("expected ServerRouting rolled back on netfilter failure, got %+v", got.ServerRouting)
	}

	// Verify GroupLinks also rolls back to prevExt.GroupLinks both on direct netfilter failure
	// and when the second reconcile fails AFTER settleGroupLinks mutated on-disk GroupLinks.
	pgID := beforeCombined.ProxyGroups[0].ID
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		GlobalTarget:       "pg:" + pgID,
		ProxyGroups:        []ProxyGroup{{ID: pgID, Name: "PG1", Interfaces: []string{"nwg0", "tunvless1"}, Check: &GroupCheck{Mode: "url", URL: "https://example.com/204"}}},
		BypassConfigured:   true,
		BypassPresets:      beforeCombined.BypassPresets,
		BypassExtraPorts:   beforeCombined.BypassExtraPorts,
		BypassExtraSubnets: beforeCombined.BypassExtraSubnets,
		BypassDomains:      beforeCombined.BypassDomains,
	}); err != nil {
		t.Fatalf("ApplyExtConfig seed GroupLinks: %v", err)
	}
	if err := op.updateGroupLinks(func(map[string]string) map[string]string {
		return map[string]string{globalGroupID: pgID}
	}); err != nil {
		t.Fatalf("updateGroupLinks seed: %v", err)
	}
	var linkNfCall int
	op.SetNetfilterStrictHook(func(_ context.Context, ext ExtConfig, _ []Group) error {
		linkNfCall++
		// Call #1 succeeds in applyGroupsWithExtTransactionLocked (allowing settleGroupLinks to run);
		// Call #2 fails in reconcileExtLockedWithRollback after settleGroupLinks mutated GroupLinks;
		// Call #3 (rollback) succeeds.
		if linkNfCall == 2 {
			return errors.New("mock netfilter fail after settleGroupLinks")
		}
		return nil
	})
	if _, err := op.ApplyExtConfig(ctx, ExtConfig{
		GlobalTarget:       "",
		ProxyGroups:        []ProxyGroup{{ID: pgID, Name: "PG1", Interfaces: []string{"nwg0", "tunvless1"}, Check: &GroupCheck{Mode: "url", URL: "https://example.com/204"}}},
		BypassConfigured:   true,
		BypassPresets:      beforeCombined.BypassPresets,
		BypassExtraPorts:   beforeCombined.BypassExtraPorts,
		BypassExtraSubnets: beforeCombined.BypassExtraSubnets,
		BypassDomains:      beforeCombined.BypassDomains,
	}); err == nil {
		t.Fatal("expected ApplyExtConfig clearing GlobalTarget to fail on second netfilter reconcile")
	}
	afterLinkRb := op.LoadExtConfig()
	if afterLinkRb.GroupLinks[globalGroupID] != pgID || afterLinkRb.GlobalTarget != "pg:"+pgID {
		t.Fatalf("expected GroupLinks[%s]=%q and GlobalTarget restored on rollback, got %+v", globalGroupID, pgID, afterLinkRb)
	}
}

func TestAutolistExcludesVoWiFiAndNoFakeIP(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{ConfigDir: dir})
	tunnelOff := false
	if err := op.SaveGroupsFile([]Group{
		{ID: VoWiFiGroupID, Name: "VoWiFi", Interface: GroupInterface{"eth3"}, Enable: true, Resolve: GroupResolve{Tunnel: &tunnelOff, NoFakeIP: true}},
		{ID: "aabb1122", Name: "DirectCustom", Interface: GroupInterface{"eth3"}, Enable: true, Resolve: GroupResolve{Tunnel: &tunnelOff, NoFakeIP: true}},
		{ID: "aabb1123", Name: "AdsBlock", Interface: GroupInterface{"block"}, Enable: true, Block: "null"},
	}); err != nil {
		t.Fatalf("SaveGroupsFile: %v", err)
	}
	for _, gid := range []string{VoWiFiGroupID, "aabb1122", "aabb1123"} {
		if _, _, err := op.AddConfirmedCandidate(context.Background(), "blocked.example.com", gid); !errors.Is(err, ErrCandidateGroupIneligible) {
			t.Fatalf("expected ErrCandidateGroupIneligible for %s, got %v", gid, err)
		}
	}
}

func TestEnsureDefaultBypassExtConfig_GuardsCorruptAndRecovery(t *testing.T) {
	corruptDir := t.TempDir()
	corruptOp := NewOperator(Options{ConfigDir: corruptDir})
	const corruptJSON = "{corrupt json"
	if err := os.WriteFile(corruptOp.extConfigPath(), []byte(corruptJSON), 0644); err != nil {
		t.Fatalf("write corrupt awgm-ext.json: %v", err)
	}
	corruptOp.ensureDefaultBypassExtConfig()
	raw, err := os.ReadFile(corruptOp.extConfigPath())
	if err != nil || string(raw) != corruptJSON {
		t.Fatalf("expected corrupt awgm-ext.json preserved untouched, got err=%v content=%q", err, string(raw))
	}

	recDir := t.TempDir()
	recOp := NewOperator(Options{ConfigDir: recDir})
	if err := recOp.SetRecoveryRequired("locked"); err != nil {
		t.Fatalf("SetRecoveryRequired: %v", err)
	}
	recOp.ensureDefaultBypassExtConfig()
	if _, err := os.Stat(recOp.extConfigPath()); !os.IsNotExist(err) {
		t.Fatalf("expected ensureDefaultBypassExtConfig skipped during recovery_required, stat err=%v", err)
	}
}

func TestStartUpgradesLegacyLoopbackBindEvenWhenAlreadyRunning(t *testing.T) {
	dir := t.TempDir()
	confPath := filepath.Join(dir, "firc.conf")
	legacyConf := "version: \"1.0\"\napp:\n  dnsProxy:\n    host:\n      address: \"127.0.0.1\"\n      port: 3553\n"
	if err := os.WriteFile(confPath, []byte(legacyConf), 0644); err != nil {
		t.Fatalf("write legacy firc.conf: %v", err)
	}

	var putAddr string
	mockSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodGet && (r.URL.Path == "/api/v1/system" || r.URL.Path == "/api/v1/system/netfilter"):
			_, _ = w.Write([]byte(`{"ok":true}`))
		case r.Method == http.MethodGet && r.URL.Path == "/api/v1/system/settings":
			_, _ = w.Write([]byte(`{"settings":{"app.dnsProxy.host.address":"127.0.0.1"}}`))
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/system/settings":
			var body struct {
				Settings map[string]any `json:"settings"`
			}
			_ = json.NewDecoder(r.Body).Decode(&body)
			if v, ok := body.Settings["app.dnsProxy.host.address"].(string); ok {
				putAddr = v
			}
			_, _ = w.Write([]byte(`{"applied":[],"pendingRestart":["app.dnsProxy.host.address"]}`))
		case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/api/v1/groups"):
			_, _ = w.Write([]byte(`{"groups":[]}`))
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/groups":
			_, _ = w.Write([]byte(`{"groups":[]}`))
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer mockSrv.Close()

	op := NewOperator(Options{
		ConfigDir:   dir,
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetClient(NewHTTPClient(mockSrv.URL, mockSrv.Client()))
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })

	if err := op.Start(context.Background()); err != nil {
		t.Fatalf("Start: %v", err)
	}
	defer func() { _ = op.Stop(context.Background()) }()

	upgradedBytes, err := os.ReadFile(confPath)
	if err != nil {
		t.Fatalf("read upgraded firc.conf: %v", err)
	}
	if !strings.Contains(string(upgradedBytes), "[::]") || strings.Contains(string(upgradedBytes), "127.0.0.1") {
		t.Fatalf("expected Start to upgrade firc.conf to [::] even when fircd already running, got:\n%s", string(upgradedBytes))
	}
	if putAddr != "[::]" {
		t.Fatalf("expected running mock fircd to receive PutSettings address [::], got %q", putAddr)
	}
}

func TestNormalizeGroupResolve_NoFakeIP(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{ConfigDir: dir})
	tunnelOff := false
	in := []Group{
		{ID: "aabb1122", Name: "WAN", Interface: GroupInterface{"eth3"}, Resolve: GroupResolve{Tunnel: &tunnelOff, NoFakeIP: true}},
		{ID: "aabb1123", Name: "DNS", Interface: GroupInterface{"dns"}, Resolve: GroupResolve{Server: "9.9.9.9", NoFakeIP: true}},
		{ID: "aabb1124", Name: "BLK", Interface: GroupInterface{"block"}, Resolve: GroupResolve{NoFakeIP: true}},
	}
	if err := op.SaveGroupsFile(in); err != nil {
		t.Fatalf("SaveGroupsFile: %v", err)
	}
	loaded, err := op.LoadGroupsFile()
	if err != nil || len(loaded) != 3 {
		t.Fatalf("LoadGroupsFile: %v (%+v)", err, loaded)
	}
	if !loaded[0].Resolve.NoFakeIP {
		t.Fatalf("expected WAN group to retain NoFakeIP=true, got %+v", loaded[0].Resolve)
	}
	if loaded[1].Resolve.NoFakeIP || loaded[2].Resolve.NoFakeIP {
		t.Fatalf("expected dns and block groups to clear NoFakeIP, got dns=%+v block=%+v", loaded[1].Resolve, loaded[2].Resolve)
	}
}
