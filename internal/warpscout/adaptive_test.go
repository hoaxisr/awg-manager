package warpscout

import (
	"context"
	"errors"
	"fmt"
	"reflect"
	"sync"
	"testing"
	"time"
)

func TestAdaptivePassthroughWhenDisabledOrWG(t *testing.T) {
	for _, tc := range []struct {
		name string
		f    Filters
	}{
		{"disabled", Filters{Protocol: ProtocolAWG, Adaptive: false}},
		{"wireguard", Filters{Protocol: ProtocolWG, Adaptive: true, SearchSeconds: 20}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s, runner, _, _ := newTestService(t)
			runner.hits = []Hit{{Endpoint: "162.159.192.1:2408", PingMs: 22, Colo: "HEL", Loc: "FI"}}
			var gotHits int
			var gotAWG *AWGParams
			err := s.runCandidates(context.Background(), ScanParams{MaxHits: 5}, s.awgForUse(), tc.f, false, "", func(e EngineEvent, a *AWGParams) {
				if e.Type == "hit" {
					gotHits++
					gotAWG = a
				}
			})
			if err != nil {
				t.Fatalf("unexpected err: %v", err)
			}
			if len(runner.calls) != 1 || gotHits != 1 || gotAWG != nil {
				t.Fatalf("calls=%d hits=%d awg=%v", len(runner.calls), gotHits, gotAWG)
			}
		})
	}
}

func TestAdaptiveKeepsTestedSignatureAndStopsAtRTTTarget(t *testing.T) {
	s, runner, _, _ := newTestService(t)
	runner.hits = []Hit{{Endpoint: "162.159.192.1:2408", PingMs: 24, Colo: "HEL", Loc: "FI"}}
	base := s.awgForUse()
	for _, tc := range []struct{ target, calls int }{{35, 1}, {20, 4}, {0, 1}} {
		runner.calls = nil
		hits := 0
		var sawStart bool
		err := s.runCandidates(context.Background(), ScanParams{MaxCandidates: 32, MaxHits: 1}, base, Filters{Adaptive: true, MaxRTTMs: tc.target}, false, "", func(e EngineEvent, a *AWGParams) {
			if e.Type == "start" && e.Total == 4 {
				sawStart = true
			}
			if e.Type == "hit" {
				hits++
				if a == nil || *a != base {
					t.Fatal("wrong signature for selected endpoint")
				}
			}
		})
		if err != nil || len(runner.calls) != tc.calls || !sawStart {
			t.Fatalf("target %d calls %d sawStart %v error %v", tc.target, len(runner.calls), sawStart, err)
		}
		if (hits == 1) != (tc.target != 20) {
			t.Fatalf("target %d hits %d", tc.target, hits)
		}
		for _, p := range runner.calls {
			if p.Seed != runner.calls[0].Seed || p.DeadlineMs > 30000 || p.MaxHits != 1 {
				t.Fatalf("inconsistent search limits: %+v", p)
			}
		}
	}
}

type latencyTrialRunner struct{ fakeRunner }

func (r *latencyTrialRunner) Run(ctx context.Context, p ScanParams, on func(EngineEvent)) error {
	r.mu.Lock()
	n := len(r.calls)
	r.mu.Unlock()
	latency := 85
	if n == 1 {
		latency = 24
	}
	r.mu.Lock()
	r.hits = []Hit{{Endpoint: "162.159.192.1:2408", PingMs: latency, Colo: "HEL", Loc: "FI"}}
	r.mu.Unlock()
	return r.fakeRunner.Run(ctx, p, on)
}

func TestAdaptiveChangesMaskPreservesAWG3AndDemotesPoorBase(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := s.d.Store.Config()
	cfg.AWG.TimingJitter = true
	cfg.AWG.ContentPadding = "10-100"
	cfg.AWG.RandomTrailers = true
	cfg.AWG.DisableCookies = true
	if err := s.d.Store.SetAWG(cfg.AWG); err != nil {
		t.Fatalf("SetAWG: %v", err)
	}
	r := &latencyTrialRunner{}
	s.d.Runner = r
	base := s.awgForUse()

	var picked *AWGParams
	err := s.runCandidates(context.Background(), ScanParams{Ifname: "eth3", MaxHits: 1}, base, Filters{Adaptive: true, MaxRTTMs: 35}, false, "", func(e EngineEvent, a *AWGParams) {
		if e.Type != "hit" {
			return
		}
		picked = a
		if e.PingMs != 24 || a == nil || a.SignatureHostPreset != "ru_whitelist" {
			t.Fatalf("wrong candidate: %+v awg=%+v", e, a)
		}
		if !a.TimingJitter || a.ContentPadding != "10-100" || !a.RandomTrailers || !a.DisableCookies {
			t.Fatalf("AWG 3.0/3.1 flags were not preserved: %+v", a)
		}
		sig, err := signatureHex(*a)
		if err != nil || !reflect.DeepEqual(sig, r.calls[1].AWG.I) {
			t.Fatal("returned signature differs from tested one")
		}
	})
	if err != nil || len(r.calls) != 2 || picked == nil || s.lastPoorAWG == nil || *s.lastPoorAWG != base {
		t.Fatalf("unexpected trials %d, err %v, lastPoor %v", len(r.calls), err, s.lastPoorAWG)
	}

	// On the next scan on the same interface, the recently poor base must be deferred to the end.
	seq := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			// Return 0 hits for all 4 calls so we observe the full trial order.
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = seq
	baseSig, err := signatureHex(base)
	if err != nil {
		t.Fatalf("signatureHex(base): %v", err)
	}
	_ = s.runCandidates(context.Background(), ScanParams{Ifname: "eth3", MaxHits: 1}, base, Filters{Adaptive: true}, false, "", func(EngineEvent, *AWGParams) {})
	if len(seq.calls) != 4 {
		t.Fatalf("expected 4 calls, got %d", len(seq.calls))
	}
	if reflect.DeepEqual(seq.calls[0].AWG.I, baseSig) {
		t.Fatal("poor base was tried first instead of deferred")
	}
	if !reflect.DeepEqual(seq.calls[3].AWG.I, baseSig) {
		t.Fatal("poor base was not deferred to last position")
	}

	// On a different interface, base is NOT deferred.
	seq.calls = nil
	_ = s.runCandidates(context.Background(), ScanParams{Ifname: "ppp0", MaxHits: 1}, base, Filters{Adaptive: true}, false, "", func(EngineEvent, *AWGParams) {})
	if len(seq.calls) != 4 || !reflect.DeepEqual(seq.calls[0].AWG.I, baseSig) {
		t.Fatal("base should remain first on a different interface")
	}
}

type scriptedAdaptiveRunner struct {
	mu    sync.Mutex
	calls []ScanParams
	fn    func(callIdx int, p ScanParams, on func(EngineEvent)) error
}

func (r *scriptedAdaptiveRunner) Available() (string, bool) { return "/fake", true }
func (r *scriptedAdaptiveRunner) Run(_ context.Context, p ScanParams, on func(EngineEvent)) error {
	r.mu.Lock()
	idx := len(r.calls)
	r.calls = append(r.calls, p)
	r.mu.Unlock()
	return r.fn(idx, p, on)
}

func TestAdaptiveCollectsMultipleHitsAndUpsertsFasterDuplicate(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			switch callIdx {
			case 0:
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.1:2408", PingMs: 85, Colo: "HEL", Loc: "FI", Warp: "on"})
			case 1:
				// Same endpoint faster + second endpoint reaches limit=2.
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.1:2408", PingMs: 24, Colo: "HEL", Loc: "FI", Warp: "on"})
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.2:2408", PingMs: 31, Colo: "ARN", Loc: "SE", Warp: "on"})
			}
			on(EngineEvent{Type: "done", Scanned: 10})
			return nil
		},
	}
	s.d.Runner = r
	var collected []Hit
	err := s.runCandidates(context.Background(), ScanParams{MaxHits: 2}, s.awgForUse(), Filters{Adaptive: true}, false, "", func(e EngineEvent, a *AWGParams) {
		if e.Type == "hit" {
			h := e.Hit()
			h.AWG = a
			collected = upsertHit(collected, h)
		}
	})
	if err != nil {
		t.Fatalf("unexpected err: %v", err)
	}
	if len(r.calls) != 2 {
		t.Fatalf("expected 2 trials, got %d", len(r.calls))
	}
	// Each trial requests full limit so shared Seed never stalls re-discovering an already-seen hit.
	if r.calls[0].MaxHits != 2 || r.calls[1].MaxHits != 2 {
		t.Fatalf("unexpected MaxHits: %d, %d", r.calls[0].MaxHits, r.calls[1].MaxHits)
	}
	sortHits(collected)
	if len(collected) != 2 {
		t.Fatalf("expected 2 unique hits, got %+v", collected)
	}
	if collected[0].Endpoint != "162.159.192.1:2408" || collected[0].PingMs != 24 || collected[0].AWG == nil || collected[0].AWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("expected faster ru_whitelist hit for ep1, got %+v", collected[0])
	}
	if collected[1].Endpoint != "162.159.192.2:2408" || collected[1].PingMs != 31 {
		t.Fatalf("unexpected second hit: %+v", collected[1])
	}
}

func TestAdaptiveSingleServerTelegramFilter(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			if !p.ProbeTG || !p.RequireTG {
				t.Errorf("call %d missing single-server TG probe flags: %+v", callIdx, p)
			}
			if callIdx == 0 {
				// Hit without TgOK must be filtered out.
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.1:2408", PingMs: 20, TgOK: false})
			} else {
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.9:2408", PingMs: 28, TgOK: true})
			}
			on(EngineEvent{Type: "done", Scanned: 5})
			return nil
		},
	}
	s.d.Runner = r
	var got []Hit
	err := s.runCandidates(
		context.Background(),
		ScanParams{Concurrency: 48, ProbeTG: true, RequireTG: true, MaxHits: 1},
		s.awgForUse(),
		Filters{Adaptive: true, RequireTelegram: true},
		false,
		"",
		func(e EngineEvent, a *AWGParams) {
			if e.Type == "hit" {
				h := e.Hit()
				h.AWG = a
				got = append(got, h)
			}
		},
	)
	if err != nil {
		t.Fatalf("unexpected err: %v", err)
	}
	if len(r.calls) != 2 || r.calls[0].Concurrency != 48 || r.calls[1].Concurrency != 48 {
		t.Fatalf("expected 2 direct single-server TG trials at concurrency 48, got %d calls", len(r.calls))
	}
	if len(got) != 1 || got[0].Endpoint != "162.159.192.9:2408" || !got[0].TgOK || got[0].AWG == nil {
		t.Fatalf("unexpected hits: %+v", got)
	}
}

func TestAdaptiveUsesProfileHistoryRespectingExclusionsAndPorts(t *testing.T) {
	s, _, _, _ := newTestService(t)
	histAWG1 := AWGParams{SignatureProfile: "none", Jc: 5, Jmin: 20, Jmax: 50}
	histAWG2 := AWGParams{SignatureProfile: "none", Jc: 6, Jmin: 30, Jmax: 60}
	histAWGBadPort := AWGParams{SignatureProfile: "none", Jc: 7, Jmin: 30, Jmax: 60}
	histAWGExcl := AWGParams{SignatureProfile: "none", Jc: 8, Jmin: 30, Jmax: 60}

	// AppendHistory prepends, so append oldest first.
	for _, ev := range []SwapEvent{
		{ProfileID: "p1", ScanInterface: "eth3", NewEndpoint: "162.159.192.10:2408", OK: true, AWG: &histAWG2},
		{ProfileID: "p1", ScanInterface: "eth3", NewEndpoint: "162.159.192.11:500", OK: true, AWG: &histAWGBadPort},
		{ProfileID: "p1", ScanInterface: "eth3", NewEndpoint: "162.159.192.12:2408", OK: true, AWG: &histAWGExcl},
		{ProfileID: "p1", ScanInterface: "ppp0", NewEndpoint: "162.159.192.13:2408", OK: true, AWG: &histAWG1},
		{ProfileID: "p1", ScanInterface: "eth3", NewEndpoint: "162.159.192.14:2408", OK: true, AWG: &histAWG1},
	} {
		if err := s.d.Store.AppendHistory(ev); err != nil {
			t.Fatalf("AppendHistory: %v", err)
		}
	}

	r := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			if callIdx == 0 {
				on(EngineEvent{Type: "hit", Endpoint: p.Endpoints[0], PingMs: 19, Colo: "HEL", Loc: "FI"})
			}
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r
	var gotAWG *AWGParams
	var gotEp string
	err := s.runCandidates(
		context.Background(),
		ScanParams{
			Ifname:           "eth3",
			Ports:            []int{2408},
			ExcludeEndpoints: []string{"162.159.192.12"},
			MaxHits:          1,
		},
		s.awgForUse(),
		Filters{Adaptive: true},
		false,
		"p1",
		func(e EngineEvent, a *AWGParams) {
			if e.Type == "hit" {
				gotEp = e.Endpoint
				gotAWG = a
			}
		},
	)
	if err != nil {
		t.Fatalf("unexpected err: %v", err)
	}
	if len(r.calls) != 1 || gotEp != "162.159.192.14:2408" || gotAWG == nil || *gotAWG != histAWG1 {
		t.Fatalf("expected newest valid history hit first, calls=%d ep=%q awg=%+v", len(r.calls), gotEp, gotAWG)
	}
	if !reflect.DeepEqual(r.calls[0].Endpoints, []string{"162.159.192.14:2408"}) || r.calls[0].MaxCandidates != 1 {
		t.Fatalf("expected single-endpoint history probe, got %+v", r.calls[0])
	}
}

func TestNormalizeFiltersAdaptiveBounds(t *testing.T) {
	f := normalizeFilters(Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 0})
	if !f.Adaptive || f.SearchSeconds != adaptiveSearchDefaultSec {
		t.Fatalf("expected default search seconds %d, got %+v", adaptiveSearchDefaultSec, f)
	}
	f = normalizeFilters(Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 2})
	if f.SearchSeconds != adaptiveSearchMinSec {
		t.Fatalf("expected min clamped %d, got %+v", adaptiveSearchMinSec, f)
	}
	f = normalizeFilters(Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 999})
	if f.SearchSeconds != adaptiveSearchMaxSec {
		t.Fatalf("expected max clamped %d, got %+v", adaptiveSearchMaxSec, f)
	}
	f = normalizeFilters(Filters{Protocol: ProtocolWG, Adaptive: true, SearchSeconds: 45})
	if f.Adaptive || f.SearchSeconds != 0 {
		t.Fatalf("expected WG to clear adaptive fields, got %+v", f)
	}
	f = normalizeFilters(Filters{Protocol: ProtocolAWG, Adaptive: false, SearchSeconds: 45})
	if f.SearchSeconds != 0 {
		t.Fatalf("expected disabled adaptive to clear searchSeconds, got %+v", f)
	}
}

func TestStartScanAdaptiveAttachesAWGAndWatchdogAppliesIt(t *testing.T) {
	s, _, tunnels, prober := newTestService(t)
	oldVerify := verifyAfterSwap
	oldRetry := verifyRetryDelay
	verifyAfterSwap = time.Millisecond
	verifyRetryDelay = 0
	t.Cleanup(func() {
		verifyAfterSwap = oldVerify
		verifyRetryDelay = oldRetry
	})

	// 1. StartScan with Adaptive: true attaches the winning AWG to ScanSnapshot().Hits.
	r := &latencyTrialRunner{}
	s.d.Runner = r
	if err := s.StartScan(ScanRequest{
		Filters: Filters{Protocol: ProtocolAWG, Adaptive: true, MaxRTTMs: 35, SearchSeconds: 15},
		MaxHits: 1,
	}); err != nil {
		t.Fatalf("StartScan: %v", err)
	}
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		if !s.ScanSnapshot().Running {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	snap := s.ScanSnapshot()
	if snap.Running || snap.Error != "" || len(snap.Hits) != 1 || snap.Hits[0].AWG == nil {
		t.Fatalf("unexpected scan snapshot: %+v", snap)
	}
	if snap.Hits[0].AWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("expected ru_whitelist AWG on hit, got %+v", snap.Hits[0].AWG)
	}

	// 2. Watchdog swap with Adaptive: true applies the winning AWG and records it in History.
	tunnels.refs[key(TargetKernel, "t1")] = &TunnelRef{
		Mode:     TargetKernel,
		ID:       "t1",
		Name:     "WARP",
		Iface:    "awg1",
		Endpoint: "162.159.192.99:2408",
		IsWarp:   true,
		Running:  true,
	}
	prober.def = TraceResult{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 25}
	prober.err = nil

	// Reset runner & poor state so trial 1 (ru_whitelist) wins.
	s.lastPoorAWG = nil
	r2 := &latencyTrialRunner{}
	s.d.Runner = r2
	prof := Profile{
		ID:               "p-adapt",
		Name:             "WARP",
		Enabled:          true,
		TargetMode:       TargetKernel,
		TargetID:         "t1",
		Filters:          Filters{Protocol: ProtocolAWG, Adaptive: true, MaxRTTMs: 35, SearchSeconds: 15},
		CheckIntervalSec: 60,
		FailThreshold:    1,
		CooldownSec:      60,
	}
	st := &watcherState{}
	s.swap(context.Background(), prof, tunnels.refs[key(TargetKernel, "t1")], "test adaptive", st)

	tunnels.mu.Lock()
	swapOpts := append([]SwapOptions(nil), tunnels.swapOpts...)
	tunnels.mu.Unlock()
	if len(swapOpts) != 1 || swapOpts[0].AWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("watchdog did not apply adaptive AWG: %+v", swapOpts)
	}
	hist := s.d.Store.History()
	if len(hist) == 0 || !hist[0].OK || hist[0].AWG == nil || hist[0].AWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("watchdog history missing adaptive AWG: %+v", hist)
	}

	// 3. When post-swap verification fails, watchdog marks that adaptive AWG as lastPoorAWG.
	prober.err = errors.New("trace timeout")
	s.lastPoorAWG = nil
	r3 := &latencyTrialRunner{}
	s.d.Runner = r3
	s.swap(context.Background(), prof, tunnels.refs[key(TargetKernel, "t1")], "verify fail", st)
	if s.lastPoorAWG == nil || s.lastPoorAWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("expected failed post-swap verification to mark ru_whitelist as poor, got %+v", s.lastPoorAWG)
	}

	// 4. Service.State() deep-copies Hit.AWG pointers so mutating snapshot does not alias Service.
	stSnap := s.State()
	if len(stSnap.Scan.Hits) != 1 || stSnap.Scan.Hits[0].AWG == nil {
		t.Fatalf("expected scan hit with AWG in State(), got %+v", stSnap.Scan)
	}
	stSnap.Scan.Hits[0].AWG.Jc = 99
	if s.ScanSnapshot().Hits[0].AWG.Jc == 99 {
		t.Fatal("State() aliased internal Hit.AWG pointer")
	}
}

func TestWatchdogAdaptiveHistoryFastPathShortCircuitsInOneCall(t *testing.T) {
	s, _, tunnels, prober := newTestService(t)
	oldVerify := verifyAfterSwap
	oldRetry := verifyRetryDelay
	verifyAfterSwap = time.Millisecond
	verifyRetryDelay = 0
	t.Cleanup(func() {
		verifyAfterSwap = oldVerify
		verifyRetryDelay = oldRetry
	})

	histAWG := AWGParams{SignatureProfile: "none", Jc: 5, Jmin: 20, Jmax: 50}
	if err := s.d.Store.AppendHistory(SwapEvent{
		ProfileID:     "p-hist",
		ScanInterface: "eth3",
		NewEndpoint:   "162.159.192.55:2408",
		OK:            true,
		AWG:           &histAWG,
	}); err != nil {
		t.Fatalf("AppendHistory: %v", err)
	}
	tunnels.refs[key(TargetKernel, "t1")] = &TunnelRef{
		Mode:     TargetKernel,
		ID:       "t1",
		Name:     "WARP",
		Iface:    "awg1",
		Endpoint: "162.159.192.99:2408",
		IsWarp:   true,
		Running:  true,
	}
	prober.def = TraceResult{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 22}

	r := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			if len(p.Endpoints) == 0 {
				t.Errorf("call %d expected single-endpoint history probe, got empty Endpoints", callIdx)
				on(EngineEvent{Type: "done", Scanned: 0})
				return nil
			}
			on(EngineEvent{Type: "hit", Endpoint: p.Endpoints[0], PingMs: 20, Colo: "HEL", Loc: "FI", Warp: "on"})
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r
	prof := Profile{
		ID:               "p-hist",
		Name:             "WARP",
		Enabled:          true,
		TargetMode:       TargetKernel,
		TargetID:         "t1",
		Filters:          Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 12},
		CheckIntervalSec: 60,
		FailThreshold:    1,
		CooldownSec:      60,
	}
	s.swap(context.Background(), prof, tunnels.refs[key(TargetKernel, "t1")], "history fast-path", &watcherState{})

	if len(r.calls) != 1 {
		t.Fatalf("expected history fast-path to complete in 1 runner call, got %d", len(r.calls))
	}
	if !reflect.DeepEqual(r.calls[0].Endpoints, []string{"162.159.192.55:2408"}) || r.calls[0].MaxHits != 1 {
		t.Fatalf("unexpected history fast-path params: %+v", r.calls[0])
	}
}

func TestAdaptiveMinimumSearchBudgetRespectsPerTrialFloor(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptedAdaptiveRunner{
		fn: func(_ int, _ ScanParams, on func(EngineEvent)) error {
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r
	// 2 history trials + base + 3 generated = 6 trials with minimum 12s budget:
	// even with 6 trials, every trial must get at least adaptiveMinTrialMs (2500ms).
	hist1 := AWGParams{SignatureProfile: "none", Jc: 5, Jmin: 20, Jmax: 50}
	hist2 := AWGParams{SignatureProfile: "none", Jc: 6, Jmin: 20, Jmax: 50}
	_ = s.d.Store.AppendHistory(SwapEvent{ProfileID: "p-min", ScanInterface: "eth3", NewEndpoint: "162.159.192.1:2408", OK: true, AWG: &hist1})
	_ = s.d.Store.AppendHistory(SwapEvent{ProfileID: "p-min", ScanInterface: "eth3", NewEndpoint: "162.159.192.2:2408", OK: true, AWG: &hist2})

	_ = s.runCandidates(
		context.Background(),
		ScanParams{Ifname: "eth3", MaxHits: 3},
		s.awgForUse(),
		Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 6},
		false,
		"p-min",
		func(EngineEvent, *AWGParams) {},
	)
	if len(r.calls) != 6 {
		t.Fatalf("expected 6 trials, got %d", len(r.calls))
	}
	for i, c := range r.calls {
		if c.DeadlineMs < adaptiveMinTrialMs {
			t.Fatalf("trial %d got DeadlineMs=%d below floor %d", i, c.DeadlineMs, adaptiveMinTrialMs)
		}
	}
}

func TestWatchdogAdaptiveRespectsUpdatedGlobalAWG3FlagsOverHistory(t *testing.T) {
	s, _, tunnels, prober := newTestService(t)
	oldVerify := verifyAfterSwap
	oldRetry := verifyRetryDelay
	verifyAfterSwap = time.Millisecond
	verifyRetryDelay = 0
	t.Cleanup(func() {
		verifyAfterSwap = oldVerify
		verifyRetryDelay = oldRetry
	})

	// Stale history had RandomTrailers=true, DisableCookies=true, TimingJitter=false, ContentPadding="".
	staleAWG := AWGParams{
		SignatureProfile: "none",
		Jc:               5,
		Jmin:             20,
		Jmax:             50,
		RandomTrailers:   true,
		DisableCookies:   true,
	}
	if err := s.d.Store.AppendHistory(SwapEvent{
		ProfileID:     "p-flags",
		TargetMode:    TargetKernel,
		TargetID:      "t1",
		ScanInterface: "eth3",
		NewEndpoint:   "162.159.192.55:2408",
		OK:            true,
		AWG:           &staleAWG,
	}); err != nil {
		t.Fatalf("AppendHistory: %v", err)
	}
	// Current global Config.AWG turned OFF RandomTrailers/DisableCookies and turned ON TimingJitter + ContentPadding.
	cfg := s.d.Store.Config()
	cfg.AWG.TimingJitter = true
	cfg.AWG.ContentPadding = "16-64"
	cfg.AWG.RandomTrailers = false
	cfg.AWG.DisableCookies = false
	if err := s.d.Store.SetAWG(cfg.AWG); err != nil {
		t.Fatalf("SetAWG: %v", err)
	}

	tunnels.refs[key(TargetKernel, "t1")] = &TunnelRef{
		Mode:     TargetKernel,
		ID:       "t1",
		Name:     "WARP",
		Iface:    "awg1",
		Endpoint: "162.159.192.55:2408", // Matches history NewEndpoint, exercising watchdog.go previous.AWG branch too.
		IsWarp:   true,
		Running:  true,
	}
	prober.def = TraceResult{Colo: "HEL", Loc: "FI", Warp: "on", LatencyMs: 20}

	// Case 1: history fast-path hit (on another non-excluded historical endpoint) applies updated global AWG 3.0/3.1 flags.
	staleAWG2 := AWGParams{
		SignatureProfile: "none",
		Jc:               6,
		Jmin:             25,
		Jmax:             60,
		RandomTrailers:   true,
		DisableCookies:   true,
	}
	if err := s.d.Store.AppendHistory(SwapEvent{
		ProfileID:     "p-flags",
		TargetMode:    TargetKernel,
		TargetID:      "t1",
		ScanInterface: "eth3",
		NewEndpoint:   "162.159.192.77:2408",
		OK:            true,
		AWG:           &staleAWG2,
	}); err != nil {
		t.Fatalf("AppendHistory 2: %v", err)
	}
	// Also append the matching current endpoint on top so watchdog.go hits previous.NewEndpoint == ref.Endpoint.
	if err := s.d.Store.AppendHistory(SwapEvent{
		ProfileID:     "p-flags",
		TargetMode:    TargetKernel,
		TargetID:      "t1",
		ScanInterface: "eth3",
		NewEndpoint:   "162.159.192.55:2408",
		OK:            true,
		AWG:           &staleAWG,
	}); err != nil {
		t.Fatalf("AppendHistory 3: %v", err)
	}

	r := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			if callIdx == 0 && len(p.Endpoints) == 1 {
				on(EngineEvent{Type: "hit", Endpoint: p.Endpoints[0], PingMs: 18, Colo: "HEL", Loc: "FI", Warp: "on"})
			}
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r
	prof := Profile{
		ID:               "p-flags",
		Name:             "WARP",
		Enabled:          true,
		TargetMode:       TargetKernel,
		TargetID:         "t1",
		Filters:          Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 12},
		CheckIntervalSec: 60,
		FailThreshold:    1,
		CooldownSec:      60,
	}
	s.swap(context.Background(), prof, tunnels.refs[key(TargetKernel, "t1")], "global flags update", &watcherState{})

	tunnels.mu.Lock()
	got1 := tunnels.swapOpts[len(tunnels.swapOpts)-1].AWG
	tunnels.mu.Unlock()
	if !got1.TimingJitter || got1.ContentPadding != "16-64" || got1.RandomTrailers || got1.DisableCookies {
		t.Fatalf("history fast-path kept stale AWG 3.0/3.1 flags: %+v", got1)
	}

	// Case 2: history misses -> generated preset also inherits updated global AWG 3.0/3.1 flags.
	r2 := &scriptedAdaptiveRunner{
		fn: func(callIdx int, p ScanParams, on func(EngineEvent)) error {
			// Skip history (0) and base (1); succeed on generated ru_whitelist (2).
			if callIdx == 2 {
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.88:2408", PingMs: 21, Colo: "HEL", Loc: "FI", Warp: "on"})
			}
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r2
	s.swap(context.Background(), prof, tunnels.refs[key(TargetKernel, "t1")], "preset flags update", &watcherState{})

	tunnels.mu.Lock()
	got2 := tunnels.swapOpts[len(tunnels.swapOpts)-1].AWG
	tunnels.mu.Unlock()
	if !got2.TimingJitter || got2.ContentPadding != "16-64" || got2.RandomTrailers || got2.DisableCookies {
		t.Fatalf("generated adaptive variant kept stale AWG 3.0/3.1 flags: %+v", got2)
	}
}

type ctxErrRunner struct {
	calls   int
	started chan struct{}
	once    sync.Once
}

func (r *ctxErrRunner) Available() (string, bool) { return "/fake", true }
func (r *ctxErrRunner) Run(ctx context.Context, _ ScanParams, _ func(EngineEvent)) error {
	r.calls++
	if r.started != nil {
		r.once.Do(func() { close(r.started) })
	}
	<-ctx.Done()
	return fmt.Errorf("запуск /fake: %w", ctx.Err())
}

func TestAdaptiveBudgetExpiryDuringStartIsNotAnError(t *testing.T) {
	s, _, _, _ := newTestService(t)
	oldBudget := adaptiveSearchBudget
	adaptiveSearchBudget = func(Filters) time.Duration { return 150 * time.Millisecond }
	t.Cleanup(func() { adaptiveSearchBudget = oldBudget })

	r := &ctxErrRunner{}
	s.d.Runner = r
	var done EngineEvent
	err := s.runCandidates(context.Background(), ScanParams{MaxHits: 1}, s.awgForUse(), Filters{Adaptive: true}, false, "", func(e EngineEvent, _ *AWGParams) {
		if e.Type == "done" {
			done = e
		}
	})
	if err != nil {
		t.Fatalf("expected clean nil error on budget expiry with live parent ctx, got %v", err)
	}
	if r.calls == 0 || done.Type != "done" || done.Aborted {
		t.Fatalf("unexpected calls=%d done=%+v", r.calls, done)
	}
}

func TestAdaptiveParentCancelDuringStartDoesNotSurfaceRawError(t *testing.T) {
	s, _, _, _ := newTestService(t)
	ctx, cancel := context.WithCancel(context.Background())
	started := make(chan struct{})
	r := &ctxErrRunner{started: started}
	s.d.Runner = r
	go func() {
		<-started
		cancel()
	}()
	var done EngineEvent
	var progress int
	err := s.runCandidates(ctx, ScanParams{MaxHits: 1}, s.awgForUse(), Filters{Adaptive: true}, false, "", func(e EngineEvent, _ *AWGParams) {
		if e.Type == "progress" {
			progress++
		}
		if e.Type == "done" {
			done = e
		}
	})
	if err != nil {
		t.Fatalf("expected nil error on manual parent cancel during start, got %v", err)
	}
	if !done.Aborted || progress != 0 {
		t.Fatalf("expected Aborted=true and 0 bogus progress events, got done=%+v progress=%d", done, progress)
	}
}

func TestWatchdogNestedOversizedBaseDemotedAfterVerifyFailure(t *testing.T) {
	s, _, tunnels, prober := newTestService(t)
	oldVerify := verifyAfterSwap
	oldRetry := verifyRetryDelay
	verifyAfterSwap = time.Millisecond
	verifyRetryDelay = 0
	t.Cleanup(func() {
		verifyAfterSwap = oldVerify
		verifyRetryDelay = oldRetry
	})

	// Configure oversized custom random signature in global Config.AWG and a second slot for WARP-in-WARP.
	rawBase := AWGParams{
		SignatureProfile: SignatureCustom,
		Jc:               4,
		Jmin:             20,
		Jmax:             60,
		I1:               "<b 0xc000000001><r 1300>",
	}
	if err := s.d.Store.SetAWG(rawBase); err != nil {
		t.Fatalf("SetAWG: %v", err)
	}
	if err := s.d.Store.SetInnerAccount(&Account{
		ID: "a2", Token: "tok2", PrivateKey: "cHJpdjI=", PublicKey: "pub2",
		PeerPublicKey: WarpPeerPublicKey, AddressV4: "172.16.0.3",
	}); err != nil {
		t.Fatalf("SetInnerAccount: %v", err)
	}
	tunnels.refs[key(TargetNative, "outer1")] = &TunnelRef{
		Mode:           TargetNative,
		ID:             "outer1",
		Name:           "Outer WARP",
		Iface:          "nwg0",
		Endpoint:       "162.159.192.5:2408",
		LocalPublicKey: "pub",
		IsWarp:         true,
		Running:        true,
	}
	tunnels.refs[key(TargetNative, "inner1")] = &TunnelRef{
		Mode:        TargetNative,
		ID:          "inner1",
		Name:        "Inner WARP",
		Iface:       "nwg1",
		Endpoint:    "162.159.192.99:2408",
		IsWarp:      true,
		Running:     true,
		ViaMode:     TargetNative,
		ViaTunnelID: "outer1",
		ViaIface:    "nwg0",
		ViaLabel:    "Outer WARP",
		ViaEndpoint: "162.159.192.5:2408",
		ViaRunning:  true,
	}
	prof := Profile{
		ID:               "p-nested",
		Name:             "Inner WARP",
		Enabled:          true,
		TargetMode:       TargetNative,
		TargetID:         "inner1",
		Filters:          Filters{Protocol: ProtocolAWG, Adaptive: true, SearchSeconds: 12},
		CheckIntervalSec: 60,
		FailThreshold:    1,
		CooldownSec:      60,
	}

	// Swap 1: Trial 0 (rawBase fitted) passes scanner, then post-swap Trace fails.
	r1 := &scriptedAdaptiveRunner{
		fn: func(callIdx int, _ ScanParams, on func(EngineEvent)) error {
			if callIdx == 0 {
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.20:2408", PingMs: 25, Colo: "HEL", Loc: "FI", Warp: "on"})
			}
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r1
	prober.err = errors.New("trace timeout")
	s.swap(context.Background(), prof, tunnels.refs[key(TargetNative, "inner1")], "verify fail nested", &watcherState{})
	if s.lastPoorAWG == nil || *s.lastPoorAWG != rawBase {
		t.Fatalf("expected rawBase stored as lastPoorAWG after nested verify failure, got %+v", s.lastPoorAWG)
	}

	// Swap 2: rawBase must be deferred to slot 3 (last), not tried first again.
	r2 := &scriptedAdaptiveRunner{
		fn: func(_ int, _ ScanParams, on func(EngineEvent)) error {
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r2
	s.swap(context.Background(), prof, tunnels.refs[key(TargetNative, "inner1")], "retry nested", &watcherState{})
	if len(r2.calls) != 4 {
		t.Fatalf("expected 4 trials, got %d", len(r2.calls))
	}
	isBaseCall := func(p ScanParams) bool {
		return p.AWG.Jc == rawBase.Jc && p.AWG.Jmin == rawBase.Jmin && p.AWG.Jmax == rawBase.Jmax &&
			len(p.AWG.I[0]) == 2400 && p.AWG.I[0][:10] == "c000000001"
	}
	if isBaseCall(r2.calls[0]) {
		t.Fatal("oversized nested base was retried first after post-swap verify failure")
	}
	if !isBaseCall(r2.calls[3]) {
		t.Fatalf("oversized nested base was not deferred to last slot: %+v", r2.calls[3].AWG)
	}
}

func TestAdaptiveNestedOversizedRandomBaseStillDemotedAsPoor(t *testing.T) {
	s, _, _, _ := newTestService(t)
	base := AWGParams{
		SignatureProfile: SignatureCustom,
		Jc:               4,
		Jmin:             20,
		Jmax:             60,
		I1:               "<b 0xc000000001><r 1300>", // > nestedSignatureMax (1200) with random token
	}
	// Scan 1: base (call 0) fails, ru_whitelist (call 1) succeeds -> rawBase recorded as poor.
	r1 := &scriptedAdaptiveRunner{
		fn: func(callIdx int, _ ScanParams, on func(EngineEvent)) error {
			if callIdx == 1 {
				on(EngineEvent{Type: "hit", Endpoint: "162.159.192.1:2408", PingMs: 22, Colo: "HEL", Loc: "FI", Warp: "on"})
			}
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r1
	if err := s.runCandidates(context.Background(), ScanParams{Ifname: "nwg1", MaxHits: 1}, base, Filters{Adaptive: true}, true, "", func(EngineEvent, *AWGParams) {}); err != nil {
		t.Fatalf("scan 1 err: %v", err)
	}
	if s.lastPoorAWG == nil || *s.lastPoorAWG != base {
		t.Fatalf("expected rawBase stored in lastPoorAWG, got %+v", s.lastPoorAWG)
	}

	// Scan 2: nested re-fits base with fresh random bytes, yet base must still be deferred to last (index 3).
	r2 := &scriptedAdaptiveRunner{
		fn: func(_ int, _ ScanParams, on func(EngineEvent)) error {
			on(EngineEvent{Type: "done", Scanned: 1})
			return nil
		},
	}
	s.d.Runner = r2
	_ = s.runCandidates(context.Background(), ScanParams{Ifname: "nwg1", MaxHits: 1}, base, Filters{Adaptive: true}, true, "", func(EngineEvent, *AWGParams) {})
	if len(r2.calls) != 4 {
		t.Fatalf("expected 4 trials, got %d", len(r2.calls))
	}
	// base had Jc=4, Jmin=20, Jmax=60 and I1 prefix 0xc000000001; check it was deferred to slot 3 (not slot 0).
	if r2.calls[0].AWG.Jc == base.Jc && r2.calls[0].AWG.Jmin == base.Jmin && r2.calls[0].AWG.Jmax == base.Jmax &&
		len(r2.calls[0].AWG.I[0]) == 2400 && r2.calls[0].AWG.I[0][:10] == "c000000001" {
		t.Fatal("oversized custom nested base was tried first instead of deferred")
	}
	if !(r2.calls[3].AWG.Jc == base.Jc && r2.calls[3].AWG.Jmin == base.Jmin && r2.calls[3].AWG.Jmax == base.Jmax &&
		len(r2.calls[3].AWG.I[0]) == 2400 && r2.calls[3].AWG.I[0][:10] == "c000000001") {
		t.Fatalf("oversized custom nested base was not deferred to last slot: %+v", r2.calls[3].AWG)
	}
}
