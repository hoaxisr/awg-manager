package firc

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
)

type fakeIptablesState struct {
	mu           sync.Mutex
	filterChains map[string][]string
	natChains    map[string][]string
	mangleChain  map[string][]string
	failCmdSub   string
	cmdLog       []string
}

func newFakeIptablesState() *fakeIptablesState {
	return &fakeIptablesState{
		filterChains: make(map[string][]string),
		natChains:    make(map[string][]string),
		mangleChain:  make(map[string][]string),
	}
}

func (st *fakeIptablesState) runner(_ context.Context, args ...string) ([]byte, error) {
	st.mu.Lock()
	defer st.mu.Unlock()

	if len(args) > 0 && args[0] == "-w" {
		args = args[1:]
	}
	cmdLine := strings.Join(args, " ")
	st.cmdLog = append(st.cmdLog, cmdLine)
	if st.failCmdSub != "" && strings.Contains(cmdLine, st.failCmdSub) {
		// Consume one-shot failure injection
		st.failCmdSub = ""
		return []byte("xtables lock / rule error"), errors.New("exit status 4")
	}

	table := "filter"
	idx := 0
	if len(args) >= 2 && args[0] == "-t" {
		table = args[1]
		idx = 2
	}
	if idx >= len(args) {
		return nil, nil
	}

	chains := st.filterChains
	if chains == nil {
		chains = make(map[string][]string)
		st.filterChains = chains
	}
	switch table {
	case "nat":
		chains = st.natChains
	case "mangle":
		chains = st.mangleChain
	}

	op := args[idx]
	switch op {
	case "-N":
		chain := args[idx+1]
		if _, ok := chains[chain]; !ok {
			chains[chain] = nil
		}
		return nil, nil
	case "-F":
		chain := args[idx+1]
		chains[chain] = nil
		return nil, nil
	case "-X":
		chain := args[idx+1]
		delete(chains, chain)
		return nil, nil
	case "-S":
		if idx+1 >= len(args) {
			keys := make([]string, 0, len(chains))
			for k := range chains {
				keys = append(keys, k)
			}
			sort.Strings(keys)
			var sb strings.Builder
			for _, ch := range keys {
				sb.WriteString("-N " + ch + "\n")
				for _, r := range chains[ch] {
					sb.WriteString("-A " + ch + " " + r + "\n")
				}
			}
			return []byte(sb.String()), nil
		}
		chain := args[idx+1]
		rules, ok := chains[chain]
		if !ok {
			return []byte("No chain/target/match by that name"), errors.New("exit status 1")
		}
		var sb strings.Builder
		sb.WriteString("-N " + chain + "\n")
		for _, r := range rules {
			sb.WriteString("-A " + chain + " " + r + "\n")
		}
		return []byte(sb.String()), nil
	case "-C":
		chain := args[idx+1]
		spec := strings.Join(args[idx+2:], " ")
		for _, r := range chains[chain] {
			if r == spec {
				return nil, nil
			}
		}
		return nil, errors.New("exit status 1")
	case "-A":
		chain := args[idx+1]
		spec := strings.Join(args[idx+2:], " ")
		chains[chain] = append(chains[chain], spec)
		return nil, nil
	case "-I":
		chain := args[idx+1]
		rest := args[idx+2:]
		pos := 1
		if len(rest) > 0 {
			if p, err := strconv.Atoi(rest[0]); err == nil && p >= 1 {
				pos = p
				rest = rest[1:]
			}
		}
		spec := strings.Join(rest, " ")
		cur := chains[chain]
		ins := pos - 1
		if ins > len(cur) {
			ins = len(cur)
		}
		next := make([]string, 0, len(cur)+1)
		next = append(next, cur[:ins]...)
		next = append(next, spec)
		next = append(next, cur[ins:]...)
		chains[chain] = next
		return nil, nil
	case "-D":
		chain := args[idx+1]
		if len(args) == idx+3 {
			if ruleNum, err := strconv.Atoi(args[idx+2]); err == nil {
				rules := chains[chain]
				if ruleNum >= 1 && ruleNum <= len(rules) {
					pos := ruleNum - 1
					chains[chain] = append(append([]string(nil), rules[:pos]...), rules[pos+1:]...)
					return nil, nil
				}
				return []byte("Index of deletion too big."), errors.New("exit status 1")
			}
		}
		spec := strings.Join(args[idx+2:], " ")
		rules := chains[chain]
		for i, r := range rules {
			if r == spec {
				chains[chain] = append(append([]string(nil), rules[:i]...), rules[i+1:]...)
				return nil, nil
			}
		}
		return nil, errors.New("exit status 1")
	default:
		return nil, nil
	}
}

func TestSyncNatMirrorChainFaultInjectionAndRepair(t *testing.T) {
	st := newFakeIptablesState()
	SetExtIptablesRunner(st.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()

	rule1 := "-d 198.18.0.10/32 -p tcp -j DNAT --to-destination 142.250.74.10:443"
	rule2 := "-d 198.18.0.11/32 -p tcp -j DNAT --to-destination 142.250.74.11:443"
	st.natChains["FIRC_DNAT"] = []string{rule1, rule2}
	st.natChains["FEXT_DNAT"] = []string{rule1} // rule1 already exists so chain is non-empty

	// 1. Inject failure when appending rule2
	st.mu.Lock()
	st.failCmdSub = "-t nat -A FEXT_DNAT " + rule2
	st.mu.Unlock()

	_, err := syncNatMirrorChain(context.Background(), "FEXT_DNAT", "FIRC_DNAT")
	if err == nil {
		t.Fatal("expected syncNatMirrorChain to return error when rule insertion fails")
	}

	mirrorNetfilterMu.Lock()
	_, cachedAfterFail := lastNatChainSigs["FEXT_DNAT"]
	mirrorNetfilterMu.Unlock()
	if cachedAfterFail {
		t.Fatal("failed NAT mirror sync must NOT cache signature in lastNatChainSigs")
	}

	// 2. Next reconcile without any change to FIRC_DNAT must NOT short-circuit and must repair rule2
	if hasRules, err := syncNatMirrorChain(context.Background(), "FEXT_DNAT", "FIRC_DNAT"); err != nil || !hasRules {
		t.Fatalf("expected repair syncNatMirrorChain to succeed, got hasRules=%v err=%v", hasRules, err)
	}

	st.mu.Lock()
	gotRules := append([]string(nil), st.natChains["FEXT_DNAT"]...)
	st.mu.Unlock()
	if len(gotRules) != 2 {
		t.Fatalf("expected 2 rules in FEXT_DNAT after repair, got %v", gotRules)
	}

	// 3. Remove rule2 from FIRC_DNAT and inject failure on deleting rule2 from FEXT_DNAT
	st.mu.Lock()
	st.natChains["FIRC_DNAT"] = []string{rule1}
	st.failCmdSub = "-t nat -D FEXT_DNAT " + rule2
	st.mu.Unlock()

	_, err = syncNatMirrorChain(context.Background(), "FEXT_DNAT", "FIRC_DNAT")
	if err == nil {
		t.Fatal("expected syncNatMirrorChain to return error when rule deletion fails")
	}

	// 4. Subsequent reconcile must retry deleting rule2 and succeed
	if hasRules, err := syncNatMirrorChain(context.Background(), "FEXT_DNAT", "FIRC_DNAT"); err != nil || !hasRules {
		t.Fatalf("expected repair of failed deletion to succeed, got hasRules=%v err=%v", hasRules, err)
	}
	st.mu.Lock()
	gotAfterDel := append([]string(nil), st.natChains["FEXT_DNAT"]...)
	st.mu.Unlock()
	if len(gotAfterDel) != 1 || gotAfterDel[0] != rule1 {
		t.Fatalf("expected only rule1 in FEXT_DNAT after deletion repair, got %v", gotAfterDel)
	}
}

func TestSyncGroupMirrorChainFaultInjectionAndRepair(t *testing.T) {
	st := newFakeIptablesState()
	SetExtIptablesRunner(st.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()

	srcRule1 := "-A FIRC_GRP_1 -m set --match-set firc_g1 dst -j MARK --set-xmark 0x100/0xff00"
	srcRule2 := "-A FIRC_GRP_1 -d 8.8.8.8/32 -j MARK --set-xmark 0x100/0xff00"
	rawRules := "-N FIRC_GRP_1\n" + srcRule1 + "\n" + srcRule2 + "\n"
	dstRule1 := "-m set --match-set firc_g1 dst " + fircNewFlowMatch + " -j MARK --set-xmark 0x100/0xff00"
	dstRule2 := "-d 8.8.8.8/32 " + fircNewFlowMatch + " -j MARK --set-xmark 0x100/0xff00"

	st.mangleChain["FEXT_GRP_1"] = []string{dstRule1}
	st.mu.Lock()
	st.failCmdSub = "-t mangle -A FEXT_GRP_1 " + dstRule2
	st.mu.Unlock()

	if err := syncGroupMirrorChain(context.Background(), "FEXT_GRP_1", "FIRC_GRP_1", "0x100/0xff00", rawRules); err == nil {
		t.Fatal("expected syncGroupMirrorChain to fail on injected -A error")
	}

	// Next call must repair FEXT_GRP_1 rather than short-circuiting
	if err := syncGroupMirrorChain(context.Background(), "FEXT_GRP_1", "FIRC_GRP_1", "0x100/0xff00", rawRules); err != nil {
		t.Fatalf("expected syncGroupMirrorChain repair to succeed, got: %v", err)
	}
	st.mu.Lock()
	got := append([]string(nil), st.mangleChain["FEXT_GRP_1"]...)
	st.mu.Unlock()
	if len(got) != 2 {
		t.Fatalf("expected 2 rules in FEXT_GRP_1 after repair, got %v", got)
	}
}

func TestConcurrentOutputReconcileAndFakeIPSyncSerialization(t *testing.T) {
	st := newFakeIptablesState()
	SetExtIptablesRunner(st.runner)
	defer SetExtIptablesRunner(nil)
	defer SetOnMirrorInvalidate(nil)

	var invalidations atomic.Int64
	SetOnMirrorInvalidate(func() {
		invalidations.Add(1)
	})
	InvalidateOutputRoutingCache()
	if invalidations.Load() == 0 {
		t.Fatal("expected InvalidateOutputRoutingCache to invoke onMirrorInvalidate callback")
	}

	st.natChains["FIRC_DNAT"] = []string{
		"-d 198.18.0.50/32 -p tcp -j DNAT --to-destination 142.250.74.50:443",
		"-d 198.18.0.51/32 -p tcp -j DNAT --to-destination 142.250.74.51:443",
	}
	st.natChains["FIRC_REDIR"] = nil
	st.mangleChain["FIRC_PREROUTING"] = nil
	st.mangleChain["OUTPUT"] = nil
	st.natChains["OUTPUT"] = nil

	extCfg := ExtConfig{
		ServerRouting: ServerRoutingConfig{
			EnabledServers:   []string{"vless_xhttp_server"},
			VlessXhttpServer: true,
		},
	}

	var wg sync.WaitGroup
	errCh := make(chan error, 32)

	for i := 0; i < 8; i++ {
		wg.Add(2)
		go func() {
			defer wg.Done()
			mirrorNetfilterMu.Lock()
			reconcileOutputRouting(context.Background(), extCfg, nil)
			mirrorNetfilterMu.Unlock()
		}()
		go func(idx int) {
			defer wg.Done()
			ip := "198.18.0.50"
			if idx%2 == 1 {
				ip = "198.18.0.51"
			}
			ruleSpec, realTarget, _, _, err := SyncFakeIPOutputDnat(context.Background(), ip, false)
			if err != nil {
				errCh <- fmt.Errorf("SyncFakeIPOutputDnat(%s): %w", ip, err)
				return
			}
			if ruleSpec == "" || realTarget == "" {
				errCh <- fmt.Errorf("expected non-empty ruleSpec/realTarget for %s, got ruleSpec=%q realTarget=%q", ip, ruleSpec, realTarget)
			}
		}(i)
	}

	wg.Wait()
	close(errCh)
	for err := range errCh {
		t.Fatal(err)
	}
}

func TestReviewOutputFlushFailureMustNotCommit(t *testing.T) {
	st := newFakeIptablesState()
	SetExtIptablesRunner(st.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()
	defer InvalidateOutputRoutingCache()

	staleRule := "-d 203.0.113.1/32 -j MARK --set-xmark 0x40010000/0x40ff0000"
	st.mangleChain["FEXT_OUT"] = []string{staleRule}
	st.failCmdSub = "-t mangle -F FEXT_OUT"

	extCfg := ExtConfig{
		ServerRouting: ServerRoutingConfig{
			EnabledServers:   []string{"vless_xhttp_server"},
			VlessXhttpServer: true,
		},
	}

	mirrorNetfilterMu.Lock()
	lastFextOutSig = "previous configuration"
	reconcileOutputRouting(context.Background(), extCfg, nil)
	sig := lastFextOutSig
	mirrorNetfilterMu.Unlock()
	if sig != "" {
		t.Fatalf("failed FEXT_OUT flush was committed as successful: signature=%q rules=%v", sig, st.mangleChain["FEXT_OUT"])
	}

	// Second reconcile (with lastFextOutSig == "") must still flush the stale rule and verify exact order.
	mirrorNetfilterMu.Lock()
	reconcileOutputRouting(context.Background(), extCfg, nil)
	sigAfterRepair := lastFextOutSig
	mirrorNetfilterMu.Unlock()
	if sigAfterRepair == "" {
		t.Fatalf("expected second reconcileOutputRouting to succeed and commit signature, got empty sig; rules=%v", st.mangleChain["FEXT_OUT"])
	}

	wantOrder := []string{
		fircRestoreMarkRule,
		fircSaveMarkRule,
	}
	st.mu.Lock()
	gotOrder := append([]string(nil), st.mangleChain["FEXT_OUT"]...)
	st.mu.Unlock()
	if !equalStringSlices(gotOrder, wantOrder) {
		t.Fatalf("FEXT_OUT exact order mismatch after repair:\ngot:  %v\nwant: %v", gotOrder, wantOrder)
	}

	// Corrupt rule order in-place while keeping lastFextOutSig unchanged; next reconcile must detect order mismatch and fix it.
	st.mu.Lock()
	st.mangleChain["FEXT_OUT"] = []string{wantOrder[1], wantOrder[0]}
	st.mu.Unlock()

	mirrorNetfilterMu.Lock()
	reconcileOutputRouting(context.Background(), extCfg, nil)
	mirrorNetfilterMu.Unlock()

	st.mu.Lock()
	gotFixedOrder := append([]string(nil), st.mangleChain["FEXT_OUT"]...)
	st.mu.Unlock()
	if !equalStringSlices(gotFixedOrder, wantOrder) {
		t.Fatalf("FEXT_OUT order corruption was not repaired:\ngot:  %v\nwant: %v", gotFixedOrder, wantOrder)
	}
}

func TestReviewNoutFlushAndLegacyJumpFailureMustNotCommit(t *testing.T) {
	st := newFakeIptablesState()
	SetExtIptablesRunner(st.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()
	defer InvalidateOutputRoutingCache()

	st.natChains["FIRC_REDIR"] = []string{"-p tcp -m set --match-set firc_g1 dst -j REDIRECT --to-ports 1080"}
	st.natChains["FIRC_DNAT"] = []string{"-d 198.18.0.10/32 -p tcp -j DNAT --to-destination 142.250.74.10:443"}
	st.natChains["FEXT_NOUT"] = []string{"-d 198.18.0.0/15 -j FIRC_DNAT"}

	extCfg := ExtConfig{
		ServerRouting: ServerRoutingConfig{
			EnabledServers:   []string{"vless_xhttp_server"},
			VlessXhttpServer: true,
		},
	}

	// 1. Inject failure on deleting legacy FIRC_DNAT jump from FEXT_NOUT
	st.mu.Lock()
	st.failCmdSub = "-t nat -D FEXT_NOUT -d 198.18.0.0/15 -j FIRC_DNAT"
	st.mu.Unlock()

	mirrorNetfilterMu.Lock()
	reconcileOutputRouting(context.Background(), extCfg, nil)
	sig1 := lastFextNoutSig
	mirrorNetfilterMu.Unlock()
	if sig1 != "" {
		t.Fatalf("failed FEXT_NOUT legacy jump deletion was committed as successful: sig=%q rules=%v", sig1, st.natChains["FEXT_NOUT"])
	}

	// 2. Inject failure on flushing FEXT_NOUT when stale rule is present
	st.mu.Lock()
	st.natChains["FEXT_NOUT"] = []string{"-d 198.18.0.99/32 -j ACCEPT"}
	st.failCmdSub = "-t nat -F FEXT_NOUT"
	st.mu.Unlock()

	mirrorNetfilterMu.Lock()
	lastFextNoutSig = "previous-nout-sig"
	reconcileOutputRouting(context.Background(), extCfg, nil)
	sig2 := lastFextNoutSig
	mirrorNetfilterMu.Unlock()
	if sig2 != "" {
		t.Fatalf("failed FEXT_NOUT flush was committed as successful: sig=%q rules=%v", sig2, st.natChains["FEXT_NOUT"])
	}

	// 3. Subsequent reconcile (with lastFextNoutSig == "") must repair FEXT_NOUT in exact order
	mirrorNetfilterMu.Lock()
	reconcileOutputRouting(context.Background(), extCfg, nil)
	sig3 := lastFextNoutSig
	mirrorNetfilterMu.Unlock()
	if sig3 == "" {
		t.Fatalf("expected FEXT_NOUT repair reconcile to succeed, got empty sig; rules=%v", st.natChains["FEXT_NOUT"])
	}

	wantNoutOrder := []string{
		"-p tcp -m mark --mark 0x40000000/0x40000000 -m addrtype ! --dst-type LOCAL -j FEXT_REDIR",
		"-d 198.18.0.0/15 -j FEXT_DNAT",
	}
	st.mu.Lock()
	gotNout := append([]string(nil), st.natChains["FEXT_NOUT"]...)
	st.mu.Unlock()
	if !equalStringSlices(gotNout, wantNoutOrder) {
		t.Fatalf("FEXT_NOUT exact order mismatch after repair:\ngot:  %v\nwant: %v", gotNout, wantNoutOrder)
	}
}

type fakeIpsetState struct {
	mu        sync.Mutex
	sets      map[string]map[string]bool
	ipt       *fakeIptablesState
	failOp    string
	swapCount int
	ops       []string
}

func newFakeIpsetState(ipt *fakeIptablesState) *fakeIpsetState {
	return &fakeIpsetState{
		sets: make(map[string]map[string]bool),
		ipt:  ipt,
	}
}

func (s *fakeIpsetState) resetOps() {
	s.mu.Lock()
	s.ops = nil
	s.mu.Unlock()
}

func (s *fakeIpsetState) opsSnapshot() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]string(nil), s.ops...)
}

func (s *fakeIpsetState) snapshot(name string) []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	m := s.sets[name]
	if m == nil {
		return nil
	}
	out := make([]string, 0, len(m))
	for k := range m {
		out = append(out, k)
	}
	slices.Sort(out)
	return out
}

func (s *fakeIpsetState) hasSet(name string) bool {
	s.mu.Lock()
	_, ok := s.sets[name]
	s.mu.Unlock()
	return ok
}

func (s *fakeIpsetState) iptReferencesSetLocked(setName string) bool {
	if s.ipt == nil {
		return false
	}
	s.ipt.mu.Lock()
	defer s.ipt.mu.Unlock()
	needle := "--match-set " + setName + " "
	for _, table := range []map[string][]string{s.ipt.mangleChain, s.ipt.natChains, s.ipt.filterChains} {
		for _, rules := range table {
			for _, r := range rules {
				if strings.Contains(r, needle) {
					return true
				}
			}
		}
	}
	return false
}

func (s *fakeIpsetState) runner(_ context.Context, stdin string, args ...string) ([]byte, error) {
	s.mu.Lock()
	defer s.mu.Unlock()

	if len(args) == 0 {
		return nil, errors.New("missing ipset subcommand")
	}
	cmd := args[0]
	if s.failOp != "" && s.failOp == cmd {
		s.failOp = ""
		return []byte("mock ipset error on " + cmd), errors.New("exit status 1")
	}

	switch cmd {
	case "list":
		if len(args) < 2 || args[1] == "-n" {
			names := make([]string, 0, len(s.sets))
			for name := range s.sets {
				names = append(names, name)
			}
			sort.Strings(names)
			if len(names) == 0 {
				return []byte(""), nil
			}
			return []byte(strings.Join(names, "\n") + "\n"), nil
		}
		setName := args[1]
		if _, ok := s.sets[setName]; !ok {
			return []byte("ipset v7.15: The set with the given name does not exist"), errors.New("exit status 1")
		}
		return []byte(setName + "\n"), nil
	case "create":
		s.ops = append(s.ops, strings.Join(args[:min(2, len(args))], " "))
		setName := args[1]
		if _, ok := s.sets[setName]; !ok {
			s.sets[setName] = make(map[string]bool)
		}
		return nil, nil
	case "flush":
		s.ops = append(s.ops, strings.Join(args[:min(2, len(args))], " "))
		setName := args[1]
		if _, ok := s.sets[setName]; !ok {
			return []byte("ipset v7.15: The set with the given name does not exist"), errors.New("exit status 1")
		}
		s.sets[setName] = make(map[string]bool)
		return nil, nil
	case "restore":
		s.ops = append(s.ops, "restore")
		for _, line := range strings.Split(stdin, "\n") {
			fields := strings.Fields(line)
			if len(fields) < 2 {
				continue
			}
			switch fields[0] {
			case "create":
				if _, ok := s.sets[fields[1]]; !ok {
					s.sets[fields[1]] = make(map[string]bool)
				}
			case "flush":
				s.sets[fields[1]] = make(map[string]bool)
			case "add":
				if _, ok := s.sets[fields[1]]; !ok {
					return []byte("set does not exist"), errors.New("exit status 1")
				}
				s.sets[fields[1]][fields[2]] = true
			}
		}
		return nil, nil
	case "swap":
		from, to := args[1], args[2]
		s.ops = append(s.ops, "swap "+from+" "+to)
		mFrom, ok1 := s.sets[from]
		mTo, ok2 := s.sets[to]
		if !ok1 || !ok2 {
			return []byte("ipset v7.15: The set with the given name does not exist"), errors.New("exit status 1")
		}
		s.sets[to] = mFrom
		s.sets[from] = mTo
		s.swapCount++
		return nil, nil
	case "destroy":
		setName := args[1]
		s.ops = append(s.ops, "destroy "+setName)
		if _, ok := s.sets[setName]; !ok {
			return []byte("ipset v7.15: The set with the given name does not exist"), errors.New("exit status 1")
		}
		if s.iptReferencesSetLocked(setName) {
			return []byte("ipset v7.15: Set cannot be destroyed: it is in use by a kernel component"), errors.New("exit status 1")
		}
		delete(s.sets, setName)
		return nil, nil
	default:
		return nil, nil
	}
}

// resetExtRunnerHooks возвращает штатные запуски iptables/ipset после теста.
func resetExtRunnerHooks(t *testing.T) {
	t.Helper()
	t.Cleanup(func() {
		SetExtIpsetRunner(nil)
		SetExtIptablesRunner(nil)
	})
}

func startMockRunningFircServer(t *testing.T, op *Operator, groupsMu *sync.Mutex, groups *[]Group, iptablesSt *fakeIptablesState) *httptest.Server {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Method == http.MethodGet && (r.URL.Path == "/api/v1/system" || r.URL.Path == "/api/v1/system/netfilter"):
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{"dirty":false}`))
		case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/api/v1/groups"):
			groupsMu.Lock()
			snap := cloneGroups(*groups)
			groupsMu.Unlock()
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": snap})
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/groups":
			var req struct {
				Groups []Group `json:"groups"`
			}
			_ = json.NewDecoder(r.Body).Decode(&req)
			groupsMu.Lock()
			*groups = cloneGroups(req.Groups)
			groupsMu.Unlock()
			if iptablesSt != nil {
				iptablesSt.mu.Lock()
				for _, g := range req.Groups {
					if g.Enable && g.ID != "" {
						iptablesSt.mangleChain["FIRC_"+g.ID] = []string{
							"-m set --match-set firc_" + g.ID + " dst -j FIRC_" + g.ID + "D",
						}
						iptablesSt.mangleChain["FIRC_"+g.ID+"D"] = []string{
							"-j MARK --set-xmark 0x40020000/0x40ff0000",
						}
					}
				}
				iptablesSt.mu.Unlock()
			}
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": req.Groups})
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	op.SetClient(NewHTTPClient(srv.URL, srv.Client()))
	return srv
}

func TestXHTTPOutputRouting_ConnmarkRestoreSaveDisableAndReenable(t *testing.T) {
	iptSt := newFakeIptablesState()
	ipsetSt := newFakeIpsetState(iptSt)
	SetExtIptablesRunner(iptSt.runner)
	defer SetExtIptablesRunner(nil)
	SetExtIpsetRunner(ipsetSt.runner)
	defer SetExtIpsetRunner(nil)
	InvalidateOutputRoutingCache()
	defer InvalidateOutputRoutingCache()

	op := NewOperator(Options{ConfigDir: t.TempDir(), InboundPort: 1099})
	var groupsMu sync.Mutex
	groups := []Group{{ID: "22223333", Name: "XHTTPGroup", Interface: []string{"tunvless0"}, Enable: true}}
	srv := startMockRunningFircServer(t, op, &groupsMu, &groups, iptSt)
	defer srv.Close()
	// Группы не меняются, PUT в fircd не уходит: цепочки группы — как их уже держит fircd.
	iptSt.mu.Lock()
	iptSt.mangleChain["FIRC_22223333"] = []string{"-m set --match-set firc_22223333 dst -j FIRC_22223333D"}
	iptSt.mangleChain["FIRC_22223333D"] = []string{"-j MARK --set-xmark 0x40020000/0x40ff0000"}
	iptSt.mu.Unlock()

	xhttpOn := ExtConfig{ServerRouting: ServerRoutingConfig{
		EnabledServers:   []string{"vless_xhttp_server"},
		VlessXhttpServer: true,
	}}
	assertXHTTPOut := func(stage string) {
		t.Helper()
		iptSt.mu.Lock()
		out := append([]string(nil), iptSt.mangleChain["FEXT_OUT"]...)
		grp := append([]string(nil), iptSt.mangleChain["FEXT_22223333"]...)
		hook := slices.Contains(iptSt.mangleChain["OUTPUT"], "-j FEXT_OUT")
		iptSt.mu.Unlock()
		if !hook || len(grp) == 0 || len(out) < 3 || out[0] != fircRestoreMarkRule || out[len(out)-1] != fircSaveMarkRule {
			t.Fatalf("%s: XHTTP output routing broken: hook=%v FEXT_OUT=%v FEXT_22223333=%v", stage, hook, out, grp)
		}
	}

	// A. XHTTP ON -> restore first, save last, group mirror chain populated, OUTPUT hook present.
	if _, err := op.ApplyExtConfig(context.Background(), xhttpOn); err != nil {
		t.Fatalf("XHTTP=on ApplyExtConfig failed: %v", err)
	}
	assertXHTTPOut("enable")

	// B. XHTTP OFF -> OUTPUT hook removed, FEXT_OUT emptied.
	if _, err := op.ApplyExtConfig(context.Background(), ExtConfig{}); err != nil {
		t.Fatalf("XHTTP=off ApplyExtConfig failed: %v", err)
	}
	iptSt.mu.Lock()
	outOff := append([]string(nil), iptSt.mangleChain["FEXT_OUT"]...)
	hookOff := slices.Contains(iptSt.mangleChain["OUTPUT"], "-j FEXT_OUT")
	iptSt.mu.Unlock()
	if hookOff || len(outOff) != 0 {
		t.Fatalf("XHTTP=off must drop output routing: hook=%v FEXT_OUT=%v", hookOff, outOff)
	}

	// C. XHTTP ON again -> rules restored.
	if _, err := op.ApplyExtConfig(context.Background(), xhttpOn); err != nil {
		t.Fatalf("XHTTP re-enable ApplyExtConfig failed: %v", err)
	}
	assertXHTTPOut("re-enable")
}

func TestCutoverBarrier_RetentionAndRecovery(t *testing.T) {
	iptSt := newFakeIptablesState()
	SetExtIptablesRunner(iptSt.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()

	iptSt.mu.Lock()
	iptSt.mangleChain["FORWARD"] = []string{"-j SINGBOX_TPROXY"}
	iptSt.mu.Unlock()

	var fircRunning atomic.Bool
	var failFircStart atomic.Bool
	var failActivate atomic.Bool

	mockMux := http.NewServeMux()
	mockMux.HandleFunc("/api/v1/system/netfilter", func(w http.ResponseWriter, _ *http.Request) {
		if !fircRunning.Load() {
			http.Error(w, "stopped", http.StatusServiceUnavailable)
			return
		}
		_ = json.NewEncoder(w).Encode(NetfilterHealth{Ok: true})
	})
	mockMux.HandleFunc("/api/v1/tunnels", func(w http.ResponseWriter, _ *http.Request) {
		if !fircRunning.Load() {
			http.Error(w, "stopped", http.StatusServiceUnavailable)
			return
		}
		_ = json.NewEncoder(w).Encode(PutTunnelsResponse{})
	})
	mockMux.HandleFunc("/api/v1/groups", func(w http.ResponseWriter, _ *http.Request) {
		if !fircRunning.Load() {
			http.Error(w, "stopped", http.StatusServiceUnavailable)
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"groups": []Group{}})
	})
	mockSrv := httptest.NewServer(mockMux)
	defer mockSrv.Close()

	cfgDir := t.TempDir()
	op := NewOperator(Options{ConfigDir: cfgDir})
	op.SetClient(NewHTTPClient(mockSrv.URL, mockSrv.Client()))

	assertCutoverEngagedLocked := func(stage string) {
		t.Helper()
		specsToStrings := func(specs [][]string) []string {
			out := make([]string, len(specs))
			for i, sp := range specs {
				out[i] = strings.Join(sp, " ")
			}
			return out
		}
		iptSt.mu.Lock()
		fwd := append([]string(nil), iptSt.mangleChain["FORWARD"]...)
		guard := append([]string(nil), iptSt.mangleChain[cutoverGuardChain]...)
		pre := append([]string(nil), iptSt.mangleChain["PREROUTING"]...)
		preGuard := append([]string(nil), iptSt.mangleChain[cutoverGuardPreChain]...)
		filterFwd := append([]string(nil), iptSt.filterChains["FORWARD"]...)
		filterGuard := append([]string(nil), iptSt.filterChains[cutoverGuardFwdChain]...)
		iptSt.mu.Unlock()
		if len(fwd) == 0 || fwd[0] != "-j "+cutoverGuardChain {
			t.Fatalf("%s: expected mangle FORWARD[0] == -j %s, got %v", stage, cutoverGuardChain, fwd)
		}
		if want := specsToStrings(cutoverGuardMangleRules(true)); !slices.Equal(guard, want) {
			t.Fatalf("%s: %s rules mismatch:\ngot:  %v\nwant: %v", stage, cutoverGuardChain, guard, want)
		}
		if len(filterFwd) == 0 || filterFwd[0] != "-j "+cutoverGuardFwdChain {
			t.Fatalf("%s: expected filter FORWARD[0] == -j %s, got %v", stage, cutoverGuardFwdChain, filterFwd)
		}
		if want := specsToStrings(cutoverGuardFwdRules()); !slices.Equal(filterGuard, want) {
			t.Fatalf("%s: %s rules mismatch:\ngot:  %v\nwant: %v", stage, cutoverGuardFwdChain, filterGuard, want)
		}
		if len(pre) == 0 || pre[0] != "-j "+cutoverGuardPreChain {
			t.Fatalf("%s: expected mangle PREROUTING[0] == -j %s, got %v", stage, cutoverGuardPreChain, pre)
		}
		if want := specsToStrings(cutoverGuardPreRules()); !slices.Equal(preGuard, want) {
			t.Fatalf("%s: %s rules mismatch:\ngot:  %v\nwant: %v", stage, cutoverGuardPreChain, preGuard, want)
		}
	}
	assertCutoverAbsent := func(stage string) {
		t.Helper()
		iptSt.mu.Lock()
		fwd := append([]string(nil), iptSt.mangleChain["FORWARD"]...)
		_, exists := iptSt.mangleChain[cutoverGuardChain]
		pre := append([]string(nil), iptSt.mangleChain["PREROUTING"]...)
		_, preExists := iptSt.mangleChain[cutoverGuardPreChain]
		filterFwd := append([]string(nil), iptSt.filterChains["FORWARD"]...)
		_, filterExists := iptSt.filterChains[cutoverGuardFwdChain]
		iptSt.mu.Unlock()
		if slices.Contains(fwd, "-j "+cutoverGuardChain) || exists ||
			slices.Contains(pre, "-j "+cutoverGuardPreChain) || preExists ||
			slices.Contains(filterFwd, "-j "+cutoverGuardFwdChain) || filterExists {
			t.Fatalf("%s: expected cutover guards completely removed, mangleFwd=%v/%v pre=%v/%v filterFwd=%v/%v",
				stage, fwd, exists, pre, preExists, filterFwd, filterExists)
		}
	}

	expectCutoverGuard := true
	op.SetLifecycleHooks(
		func(_ context.Context) error {
			if failFircStart.Load() {
				return errors.New("injected firc start failure")
			}
			// Guard must already be at FORWARD index 1 before starting candidate fircd when switching from sing-box.
			if expectCutoverGuard {
				assertCutoverEngagedLocked("firc_start_hook")
			} else {
				assertCutoverAbsent("firc_start_hook")
			}
			fircRunning.Store(true)
			iptSt.mu.Lock()
			iptSt.filterChains["FORWARD"] = append([]string{"-j FIRC_POOLREJECT"}, iptSt.filterChains["FORWARD"]...)
			iptSt.filterChains["FIRC_POOLREJECT"] = []string{"-d 198.18.0.0/15 -j REJECT --reject-with icmp-port-unreachable"}
			iptSt.mu.Unlock()
			return nil
		},
		func(_ context.Context) error {
			fircRunning.Store(false)
			return nil
		},
	)

	currentEngine := "sing-box"
	var orderLog []string
	hooks := EngineSwitchHooks{
		GetCurrentEngine: func(_ context.Context) (string, error) {
			return currentEngine, nil
		},
		StartTarget: func(_ context.Context, target string) error {
			orderLog = append(orderLog, "start_target:"+target)
			if expectCutoverGuard {
				assertCutoverEngagedLocked("start_target:" + target)
			} else {
				assertCutoverAbsent("start_target:" + target)
			}
			return nil
		},
		StopEngine: func(_ context.Context, eng string) error {
			orderLog = append(orderLog, "stop_engine:"+eng)
			if expectCutoverGuard {
				assertCutoverEngagedLocked("stop_engine:" + eng)
			} else {
				assertCutoverAbsent("stop_engine:" + eng)
			}
			return nil
		},
		ActivateTarget: func(_ context.Context, target string) error {
			orderLog = append(orderLog, "activate:"+target)
			if expectCutoverGuard {
				assertCutoverEngagedLocked("activate:" + target)
			} else {
				assertCutoverAbsent("activate:" + target)
			}
			if failActivate.CompareAndSwap(true, false) {
				return errors.New("injected activate failure")
			}
			return nil
		},
		CommitSettings: func(_ context.Context, target string) error {
			orderLog = append(orderLog, "commit:"+target)
			currentEngine = target
			return nil
		},
	}

	ctx := context.Background()

	// RecoveryRequired retains AWGM_CUTOVER_GUARD until ReconcileRecovery clears it,
	// and ReconcileRecovery NEVER flushes AWGM_CUTOVER_GUARD while already engaged.
	if err := op.SetRecoveryRequiredWithMeta(RecoveryMarker{Reason: "double fault", TargetEngine: "sing-box"}); err != nil {
		t.Fatalf("SetRecoveryRequiredWithMeta: %v", err)
	}
	if err := op.EngageCutoverBarrier(ctx); err != nil {
		t.Fatalf("EngageCutoverBarrier: %v", err)
	}
	assertCutoverEngagedLocked("during_recovery_required")

	failActivate.Store(false)
	failFircStart.Store(false)
	iptSt.mu.Lock()
	iptSt.cmdLog = nil
	iptSt.mu.Unlock()
	if _, err := op.ReconcileRecovery(ctx, "sing-box", hooks); err != nil {
		t.Fatalf("ReconcileRecovery failed: %v", err)
	}
	if op.IsRecoveryRequired() {
		t.Fatal("expected IsRecoveryRequired() == false after ReconcileRecovery")
	}
	iptSt.mu.Lock()
	sawUnlinkMangle := false
	sawUnlinkFilter := false
	sawUnlinkPre := false
	for _, cmd := range iptSt.cmdLog {
		switch cmd {
		case "-t mangle -D FORWARD -j " + cutoverGuardChain:
			sawUnlinkMangle = true
			continue
		case "-t filter -D FORWARD -j " + cutoverGuardFwdChain:
			sawUnlinkFilter = true
			continue
		case "-t mangle -D PREROUTING -j " + cutoverGuardPreChain:
			sawUnlinkPre = true
			continue
		}
		if (cmd == "-t mangle -F "+cutoverGuardChain && !sawUnlinkMangle) || strings.HasPrefix(cmd, "-t mangle -A "+cutoverGuardChain) ||
			(cmd == "-t filter -F "+cutoverGuardFwdChain && !sawUnlinkFilter) || strings.HasPrefix(cmd, "-t filter -A "+cutoverGuardFwdChain) ||
			(cmd == "-t mangle -F "+cutoverGuardPreChain && !sawUnlinkPre) || strings.HasPrefix(cmd, "-t mangle -A "+cutoverGuardPreChain) {
			iptSt.mu.Unlock()
			t.Fatalf("ReconcileRecovery flushed or rebuilt live cutover chain creating fail-open gap: %v", iptSt.cmdLog)
		}
	}
	iptSt.mu.Unlock()
	assertCutoverAbsent("after_reconcile_recovery")

	// 6. Break-glass ForceClearRecoveryAdmin also clears a retained AWGM_CUTOVER_GUARD.
	if err := op.SetRecoveryRequiredWithMeta(RecoveryMarker{
		Reason:       "manual breakglass barrier check",
		TransitionID: "tx-bg-guard",
		TargetEngine: "sing-box",
	}); err != nil {
		t.Fatalf("SetRecoveryRequiredWithMeta: %v", err)
	}
	if err := op.EngageCutoverBarrier(ctx); err != nil {
		t.Fatalf("EngageCutoverBarrier: %v", err)
	}
	assertCutoverEngagedLocked("before_breakglass_clear")
	if err := op.ForceClearRecoveryAdmin("FORCE_CLEAR_UNVERIFIED", BreakGlassOptions{
		Actor:        "test-admin",
		TransitionID: "tx-bg-guard",
	}); err != nil {
		t.Fatalf("ForceClearRecoveryAdmin: %v", err)
	}
	assertCutoverAbsent("after_breakglass_clear")
}

func TestEngageCutoverBarrier_FilterRejectFailureFallsBackFailClosed(t *testing.T) {
	iptSt := newFakeIptablesState()
	SetExtIptablesRunner(iptSt.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()

	iptSt.mu.Lock()
	iptSt.failCmdSub = "-j REJECT --reject-with tcp-reset"
	iptSt.mu.Unlock()

	op := NewOperator(Options{ConfigDir: t.TempDir()})
	ctx := context.Background()
	if err := op.EngageCutoverBarrier(ctx); err != nil {
		t.Fatalf("EngageCutoverBarrier unexpected error on filter REJECT failure: %v", err)
	}

	iptSt.mu.Lock()
	mangleGuard := append([]string(nil), iptSt.mangleChain[cutoverGuardChain]...)
	filterFwd := append([]string(nil), iptSt.filterChains["FORWARD"]...)
	_, filterExists := iptSt.filterChains[cutoverGuardFwdChain]
	preGuard := append([]string(nil), iptSt.mangleChain[cutoverGuardPreChain]...)
	iptSt.mu.Unlock()

	if slices.Contains(filterFwd, "-j "+cutoverGuardFwdChain) || filterExists {
		t.Fatalf("expected failed %s cleaned up, filterFwd=%v exists=%v", cutoverGuardFwdChain, filterFwd, filterExists)
	}
	wantMangle := make([]string, len(cutoverGuardRules()))
	for i, sp := range cutoverGuardRules() {
		wantMangle[i] = strings.Join(sp, " ")
	}
	if !slices.Equal(mangleGuard, wantMangle) {
		t.Fatalf("expected mangle %s fail-closed without tcp RETURN when filter guard fails:\ngot:  %v\nwant: %v", cutoverGuardChain, mangleGuard, wantMangle)
	}
	if len(preGuard) == 0 {
		t.Fatalf("expected mangle PREROUTING %s installed even when filter guard falls back", cutoverGuardPreChain)
	}
	if err := op.ReleaseCutoverBarrier(ctx); err != nil {
		t.Fatalf("ReleaseCutoverBarrier: %v", err)
	}
}

func TestEngageCutoverBarrier_ConcurrentFlushRetryAndRollbackCleanup(t *testing.T) {
	iptSt := newFakeIptablesState()
	InvalidateOutputRoutingCache()

	var flushedOnce atomic.Bool
	var unloadedOnce atomic.Bool
	SetExtIptablesRunner(func(ctx context.Context, args ...string) ([]byte, error) {
		cmd := strings.Join(args, " ")
		if strings.Contains(cmd, "-t mangle -A "+cutoverGuardPreChain+" -i br+ -p tcp") && flushedOnce.CompareAndSwap(false, true) {
			iptSt.mu.Lock()
			delete(iptSt.mangleChain, cutoverGuardPreChain)
			iptSt.mu.Unlock()
			return []byte("iptables: No chain/target/match by that name."), errors.New("exit status 1 (iptables: No chain/target/match by that name.)")
		}
		if strings.Contains(cmd, "-t mangle -I PREROUTING 1 -j "+cutoverGuardPreChain) && unloadedOnce.CompareAndSwap(false, true) {
			iptSt.mu.Lock()
			delete(iptSt.mangleChain, cutoverGuardPreChain)
			iptSt.mu.Unlock()
			return []byte("iptables v1.4.21: Couldn't load target `AWGM_CUTOVER_GUARD_PRE':No such file or directory"), errors.New("exit status 2 (Couldn't load target `AWGM_CUTOVER_GUARD_PRE':No such file or directory)")
		}
		return iptSt.runner(ctx, args...)
	})
	defer SetExtIptablesRunner(nil)

	op := NewOperator(Options{ConfigDir: t.TempDir()})
	ctx := context.Background()
	if err := op.EngageCutoverBarrier(ctx); err != nil {
		t.Fatalf("EngageCutoverBarrier failed to recover from transient table flush: %v", err)
	}
	if !flushedOnce.Load() || !unloadedOnce.Load() {
		t.Fatalf("expected both transient flush errors to trigger: flushed=%v unloaded=%v", flushedOnce.Load(), unloadedOnce.Load())
	}
	iptSt.mu.Lock()
	preGot := len(iptSt.mangleChain[cutoverGuardPreChain])
	iptSt.mu.Unlock()
	if preGot != len(cutoverGuardPreRules()) {
		t.Fatalf("expected %d rules in %s after retry, got %d", len(cutoverGuardPreRules()), cutoverGuardPreChain, preGot)
	}

	_ = op.ReleaseCutoverBarrier(ctx)

	// Permanent failure on PRE must roll back already-created FWD/FORWARD guards cleanly.
	SetExtIptablesRunner(func(ctx context.Context, args ...string) ([]byte, error) {
		cmd := strings.Join(args, " ")
		if strings.Contains(cmd, cutoverGuardPreChain) && strings.Contains(cmd, "-A") {
			return nil, errors.New("permanent pre error")
		}
		return iptSt.runner(ctx, args...)
	})
	if err := op.EngageCutoverBarrier(ctx); err == nil {
		t.Fatal("expected EngageCutoverBarrier error on permanent PRE failure")
	}
	iptSt.mu.Lock()
	_, hasMangleFwd := iptSt.mangleChain[cutoverGuardChain]
	_, hasFilterFwd := iptSt.filterChains[cutoverGuardFwdChain]
	_, hasPre := iptSt.mangleChain[cutoverGuardPreChain]
	iptSt.mu.Unlock()
	if hasMangleFwd || hasFilterFwd || hasPre {
		t.Fatalf("expected partial cutover chains cleaned up on error, mangleFwd=%v filterFwd=%v pre=%v", hasMangleFwd, hasFilterFwd, hasPre)
	}
}

func TestPoolRejectAndFextChainTeardown_OwnershipVsManualStop(t *testing.T) {
	iptSt := newFakeIptablesState()
	SetExtIptablesRunner(iptSt.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()

	iptSt.mu.Lock()
	iptSt.filterChains["FORWARD"] = []string{"-j FIRC_POOLREJECT", "-j OTHER_FILTER"}
	iptSt.filterChains["FIRC_POOLREJECT"] = []string{"-d 198.18.0.0/15 -j REJECT --reject-with icmp-port-unreachable"}
	iptSt.mangleChain["FORWARD"] = []string{"-j FEXT_MSS", "-j FOREIGN_JUMP"}
	iptSt.mangleChain["OUTPUT"] = []string{"-j FEXT_OUT"}
	iptSt.mangleChain["FEXT_MSS"] = []string{"-p tcp --tcp-flags SYN,RST SYN -j TCPMSS --clamp-mss-to-pmtu"}
	iptSt.mangleChain["FEXT_OUT"] = []string{"-j FEXT_youtube", fircSaveMarkRule}
	iptSt.mangleChain["FEXT_youtube"] = []string{"-j MARK --set-xmark 0x40010000/0x40ff0000"}
	iptSt.mangleChain["FOREIGN_MANGLE"] = []string{"-j ACCEPT"}
	iptSt.natChains["PREROUTING"] = []string{"-j FEXT_DNS"}
	iptSt.natChains["OUTPUT"] = []string{"-j FEXT_NOUT"}
	iptSt.natChains["FEXT_DNS"] = []string{"-p udp --dport 53 -j REDIRECT"}
	iptSt.natChains["FEXT_NOUT"] = []string{"-j FEXT_DNAT"}
	iptSt.natChains["FEXT_DNAT"] = []string{"-d 198.18.0.10 -j DNAT --to-destination 1.1.1.1:443"}
	iptSt.natChains["FEXT_REDIR"] = []string{"-p tcp -j REDIRECT --to-ports 1234"}
	iptSt.mu.Unlock()

	op := NewOperator(Options{ConfigDir: t.TempDir()})
	op.SetLifecycleHooks(
		func(_ context.Context) error { return nil },
		func(_ context.Context) error { return nil },
	)

	ctx := context.Background()
	if err := op.StopByUser(ctx); err != nil {
		t.Fatalf("StopByUser failed: %v", err)
	}

	iptSt.mu.Lock()
	for ch := range iptSt.mangleChain {
		if strings.HasPrefix(ch, "FEXT_") {
			iptSt.mu.Unlock()
			t.Fatalf("StopByUser left stale mangle FEXT chain %q: %v", ch, iptSt.mangleChain)
		}
	}
	for ch := range iptSt.natChains {
		if strings.HasPrefix(ch, "FEXT_") {
			iptSt.mu.Unlock()
			t.Fatalf("StopByUser left stale nat FEXT chain %q: %v", ch, iptSt.natChains)
		}
	}
	if _, ok := iptSt.mangleChain["FOREIGN_MANGLE"]; !ok {
		iptSt.mu.Unlock()
		t.Fatalf("StopByUser altered FOREIGN_MANGLE: %v", iptSt.mangleChain)
	}
	if !slices.Contains(iptSt.filterChains["FORWARD"], "-j FIRC_POOLREJECT") {
		iptSt.mu.Unlock()
		t.Fatalf("StopByUser unexpectedly removed FIRC_POOLREJECT jump while FIRC selected: %v", iptSt.filterChains["FORWARD"])
	}
	if _, ok := iptSt.filterChains["FIRC_POOLREJECT"]; !ok {
		iptSt.mu.Unlock()
		t.Fatalf("StopByUser unexpectedly removed FIRC_POOLREJECT chain while FIRC selected")
	}
	iptSt.mu.Unlock()

	// Ownership handoff (or uninstall) MUST remove FIRC_POOLREJECT without disturbing OTHER_FILTER.
	op.CleanupPoolRejectBarrier(ctx)
	iptSt.mu.Lock()
	if slices.Contains(iptSt.filterChains["FORWARD"], "-j FIRC_POOLREJECT") {
		iptSt.mu.Unlock()
		t.Fatalf("CleanupPoolRejectBarrier left FIRC_POOLREJECT jump: %v", iptSt.filterChains["FORWARD"])
	}
	if !slices.Contains(iptSt.filterChains["FORWARD"], "-j OTHER_FILTER") {
		iptSt.mu.Unlock()
		t.Fatalf("CleanupPoolRejectBarrier removed unrelated filter jump: %v", iptSt.filterChains["FORWARD"])
	}
	if _, ok := iptSt.filterChains["FIRC_POOLREJECT"]; ok {
		iptSt.mu.Unlock()
		t.Fatalf("CleanupPoolRejectBarrier left FIRC_POOLREJECT chain")
	}
	iptSt.filterChains["FORWARD"] = []string{"-j FIRC_POOLREJECT"}
	iptSt.filterChains["FIRC_POOLREJECT"] = []string{"-d 198.18.0.0/15 -j REJECT"}
	iptSt.mu.Unlock()

	cleanupPoolRejectBarrierForRoot(ctx, t.TempDir())
	iptSt.mu.Lock()
	sandboxExists := false
	_, sandboxExists = iptSt.filterChains["FIRC_POOLREJECT"]
	sandboxJumped := slices.Contains(iptSt.filterChains["FORWARD"], "-j FIRC_POOLREJECT")
	iptSt.mu.Unlock()
	if !sandboxExists || !sandboxJumped {
		t.Fatalf("cleanupPoolRejectBarrierForRoot unexpectedly touched host iptables for non-root rootDir: exists=%v jumped=%v", sandboxExists, sandboxJumped)
	}

	cleanupPoolRejectBarrierForRoot(ctx, "/")
	iptSt.mu.Lock()
	_, stillExists := iptSt.filterChains["FIRC_POOLREJECT"]
	stillJumped := slices.Contains(iptSt.filterChains["FORWARD"], "-j FIRC_POOLREJECT")
	iptSt.mu.Unlock()
	if stillExists || stillJumped {
		t.Fatalf("cleanupPoolRejectBarrierForRoot left FIRC_POOLREJECT: exists=%v jumped=%v", stillExists, stillJumped)
	}
}

func TestSyncGroupsWithExt_ProxyGroupCheckNormalizationAndPropagation(t *testing.T) {
	norm := normalizeExtConfig(ExtConfig{
		ProxyGroups: []ProxyGroup{
			{
				ID:         "legacy",
				Name:       "Legacy",
				Interfaces: []string{"eth3", "tunvless0"},
			},
			{
				ID:         "single",
				Name:       "Single",
				Interfaces: []string{"tunvless0"},
				Check:      &GroupCheck{Mode: "url", URL: "https://example.test/204", IntervalSec: 30},
			},
			{
				ID:         "kd",
				Name:       "KD",
				Interfaces: []string{"eth3", "tunvless0"},
				Check:      &GroupCheck{Mode: "keendns", URL: "https://ignored.example"},
			},
			{
				ID:         "off",
				Name:       "Off",
				Interfaces: []string{"eth3", "tunvless1"},
				Check:      &GroupCheck{Mode: "unknown", URL: "https://ignored.example", TimeoutMs: 1234},
			},
		},
	})
	if norm.ProxyGroups[0].Check != nil {
		t.Fatalf("omitted PG check must remain nil, got %+v", norm.ProxyGroups[0].Check)
	}
	if norm.ProxyGroups[1].Check == nil || norm.ProxyGroups[1].Check.Mode != "none" || norm.ProxyGroups[1].Check.URL != "" || norm.ProxyGroups[1].Check.IntervalSec != 0 {
		t.Fatalf("single-iface PG check must normalize to bare mode=none, got %+v", norm.ProxyGroups[1].Check)
	}
	if norm.ProxyGroups[2].Check == nil || norm.ProxyGroups[2].Check.Mode != "keendns" || norm.ProxyGroups[2].Check.TimeoutMs != 5000 || norm.ProxyGroups[2].Check.URL != "" {
		t.Fatalf("keendns PG check must set TimeoutMs=5000 and strip URL, got %+v", norm.ProxyGroups[2].Check)
	}
	if off := norm.ProxyGroups[3].Check; off == nil || off.Mode != "none" || off.URL != "" || off.TimeoutMs != 1234 {
		t.Fatalf("unknown PG check mode must become none and keep thresholds, got %+v", off)
	}

	// Regular user routing groups inherit the linked PG.Check, while legacy nil Check and unrelated chains stay untouched.
	matchedUserGroup := Group{
		ID:        "aa11bb22",
		Name:      "UserFallback",
		Interface: GroupInterface{"qmi_br0", "tunvless2"},
		Enable:    true,
		Check:     &GroupCheck{Mode: "none"},
	}
	legacyPGGroup := Group{
		ID:        "bb22cc33",
		Name:      "LegacyPGMatch",
		Interface: GroupInterface{"eth3", "tunvless4"},
		Enable:    true,
		Check:     &GroupCheck{Mode: "none"},
	}
	unrelatedGroup := Group{
		ID:        "cc33dd44",
		Name:      "Unrelated",
		Interface: GroupInterface{"tunvless5", "tunvless6"},
		Enable:    true,
		Check:     &GroupCheck{Mode: "none"},
	}
	propExt := ExtConfig{
		GroupLinks: map[string]string{"aa11bb22": "pg_url", "bb22cc33": "pg_legacy"},
		ProxyGroups: []ProxyGroup{
			{
				ID:         "pg_url",
				Name:       "Dacha Fallback",
				Interfaces: []string{"qmi_br0", "tunvless2"},
				Check:      &GroupCheck{Mode: "url", URL: "https://cp.cloudflare.com/generate_204"},
			},
			{
				ID:         "pg_legacy",
				Name:       "Legacy Nil Check",
				Interfaces: []string{"eth3", "tunvless4"},
			},
		},
	}
	synced, changed := syncGroupsWithExt([]Group{matchedUserGroup, legacyPGGroup, unrelatedGroup}, propExt)
	if !changed || len(synced) != 3 {
		t.Fatalf("expected user group matching PG to update, changed=%v groups=%+v", changed, synced)
	}
	if synced[0].Check == nil || synced[0].Check.Mode != "url" || synced[0].Check.URL != "https://cp.cloudflare.com/generate_204" {
		t.Fatalf("matched user group did not receive PG check: %+v", synced[0].Check)
	}
	if synced[1].Check == nil || synced[1].Check.Mode != "none" {
		t.Fatalf("legacy PG (Check==nil) must leave group check untouched, got %+v", synced[1].Check)
	}
	if synced[2].Check == nil || synced[2].Check.Mode != "none" {
		t.Fatalf("unrelated group check must remain untouched, got %+v", synced[2].Check)
	}
	if _, changedAgain := syncGroupsWithExt(synced, propExt); changedAgain {
		t.Fatal("repeated syncGroupsWithExt after PG propagation must be idempotent")
	}
}

// Вкладка со старым фронтом не присылает check: сохранённая проверка остаётся.
func TestStageExtConfigOffline_OmittedProxyGroupCheckKeepsSaved(t *testing.T) {
	op := NewOperator(Options{ConfigDir: t.TempDir()})
	saved := GroupCheck{Mode: "url", URL: "https://probe.example/204", IntervalSec: 30}
	if err := op.SaveExtConfig(ExtConfig{ProxyGroups: []ProxyGroup{
		{ID: "pg1", Name: "Old", Interfaces: []string{"eth3", "tunvless0"}, Check: &saved},
	}}); err != nil {
		t.Fatal(err)
	}

	ext, err := op.StageExtConfigOffline(context.Background(), ExtConfig{ProxyGroups: []ProxyGroup{
		{ID: "pg1", Name: "Renamed", Interfaces: []string{"eth3", "tunvless0"}},
		{ID: "pg2", Name: "New", Interfaces: []string{"eth3", "tunvless1"}},
	}})
	if err != nil {
		t.Fatal(err)
	}
	if got := ext.ProxyGroups[0]; got.Name != "Renamed" || got.Check == nil || *got.Check != saved {
		t.Fatalf("omitted check must keep the saved one, got %+v check=%+v", got, got.Check)
	}
	if ext.ProxyGroups[1].Check != nil {
		t.Fatalf("new proxy group must stay without check, got %+v", ext.ProxyGroups[1].Check)
	}

	ext, err = op.StageExtConfigOffline(context.Background(), ExtConfig{ProxyGroups: []ProxyGroup{
		{ID: "pg1", Name: "Renamed", Interfaces: []string{"eth3", "tunvless0"}, Check: &GroupCheck{Mode: "none"}},
	}})
	if err != nil || ext.ProxyGroups[0].Check == nil || ext.ProxyGroups[0].Check.Mode != "none" {
		t.Fatalf("explicit none must replace the saved check, got %+v err=%v", ext.ProxyGroups, err)
	}
}

func TestReconcileExtNetfilterStrictRetriesTransientFlush(t *testing.T) {
	resetExtRunnerHooks(t)
	InvalidateOutputRoutingCache()

	iptSt := newFakeIptablesState()
	ipsetSt := newFakeIpsetState(iptSt)
	iptSt.mu.Lock()
	iptSt.mangleChain["FIRC_22223333"] = []string{"-d 198.18.0.0/24 -j MARK --set-xmark 0x40020000/0x40ff0000"}
	iptSt.mu.Unlock()

	var flushedOnce atomic.Bool
	SetExtIptablesRunner(func(ctx context.Context, args ...string) ([]byte, error) {
		cmd := strings.Join(args, " ")
		// Simulate NDM flushing mangle right after FEXT_OUT rules are written and before verifyChainExactOrder.
		if strings.Contains(cmd, "-t mangle -A OUTPUT -j FEXT_OUT") && flushedOnce.CompareAndSwap(false, true) {
			iptSt.mu.Lock()
			delete(iptSt.mangleChain, "FEXT_OUT")
			iptSt.mu.Unlock()
			return []byte("iptables v1.4.21: Couldn't load target `FEXT_OUT':No such file or directory"), errors.New("exit status 2")
		}
		return iptSt.runner(ctx, args...)
	})
	SetExtIpsetRunner(ipsetSt.runner)

	op := NewOperator(Options{ConfigDir: t.TempDir()})
	var groupsMu sync.Mutex
	groups := []Group{{ID: "22223333", Name: "XHTTPGroup", Interface: []string{"eth3", "tunvless1"}, Enable: true}}
	srv := startMockRunningFircServer(t, op, &groupsMu, &groups, iptSt)
	defer srv.Close()

	extCfg := ExtConfig{ServerRouting: ServerRoutingConfig{
		EnabledServers:   []string{"vless_xhttp_server"},
		VlessXhttpServer: true,
	}}
	if err := op.ReconcileExtNetfilterStrict(context.Background(), extCfg, groups); err != nil {
		t.Fatalf("ReconcileExtNetfilterStrict failed after transient NDM flush: %v", err)
	}
	if !flushedOnce.Load() {
		t.Fatal("expected transient FEXT_OUT flush error to be injected")
	}
	iptSt.mu.Lock()
	defer iptSt.mu.Unlock()
	if _, ok := iptSt.mangleChain["FEXT_OUT"]; !ok || !slices.Contains(iptSt.mangleChain["OUTPUT"], "-j FEXT_OUT") {
		t.Fatalf("expected FEXT_OUT and OUTPUT jump restored after retry: out=%v all=%v", iptSt.mangleChain["OUTPUT"], iptSt.mangleChain)
	}
}

func TestStopSweepsOrphanFircIpsetsAndReleasesFextFirst(t *testing.T) {
	resetExtRunnerHooks(t)
	InvalidateOutputRoutingCache()

	iptSt := newFakeIptablesState()
	ipsetSt := newFakeIpsetState(iptSt)
	iptSt.mu.Lock()
	iptSt.mangleChain["OUTPUT"] = []string{"-j FEXT_OUT"}
	iptSt.mangleChain["FEXT_OUT"] = []string{"-j FEXT_22223333"}
	iptSt.mangleChain["FEXT_22223333"] = []string{"-m set --match-set FIRC_22223333S4 dst -j MARK --set-xmark 0x40010000/0x40ff0000"}
	iptSt.mu.Unlock()
	ipsetSt.mu.Lock()
	ipsetSt.sets["FIRC_22223333S4"] = map[string]bool{"192.0.2.50": true}
	ipsetSt.sets["FIRC_orphanS6"] = map[string]bool{"192.0.2.1": true}
	ipsetSt.sets["FOREIGN_SET"] = map[string]bool{"198.51.100.99": true}
	ipsetSt.mu.Unlock()

	SetExtIptablesRunner(iptSt.runner)
	SetExtIpsetRunner(ipsetSt.runner)

	op := NewOperator(Options{ConfigDir: t.TempDir()})
	var stopDestroyErr error
	op.SetLifecycleHooks(
		func(_ context.Context) error { return nil },
		func(ctx context.Context) error {
			// When fircd shuts down, FEXT_22223333 must already be gone so destroying FIRC_22223333S4 does not fail EBUSY.
			_, stopDestroyErr = runExtIpset(ctx, "", "destroy", "FIRC_22223333S4")
			return nil
		},
	)

	if err := op.Stop(context.Background()); err != nil {
		t.Fatalf("Operator.Stop failed: %v", err)
	}
	if stopDestroyErr != nil {
		t.Fatalf("fircd stopHook failed destroying FIRC_22223333S4 (FEXT reference still held): %v", stopDestroyErr)
	}
	if ipsetSt.hasSet("FIRC_22223333S4") {
		t.Fatal("expected FIRC_22223333S4 destroyed")
	}
	if ipsetSt.hasSet("FIRC_orphanS6") {
		t.Fatal("expected orphan FIRC_orphanS6 swept after stop")
	}
	if !ipsetSt.hasSet("FOREIGN_SET") {
		t.Fatal("FOREIGN_SET must not be modified by FIRC stop cleanup")
	}
}

func TestProxyGroupCheckIntervalSecPreservedAndPropagated(t *testing.T) {
	ext := normalizeExtConfig(ExtConfig{
		ProxyGroups: []ProxyGroup{
			{
				ID:         "pg1",
				Name:       "Primary",
				Interfaces: []string{"tunvless0", "eth3"},
				Check: &GroupCheck{
					Mode:             "url",
					URL:              "https://example.com/204",
					IntervalSec:      9999,
					TimeoutMs:        70000,
					FailThreshold:    25,
					RecoverThreshold: 25,
				},
			},
			{
				ID:         "pg2",
				Name:       "InheritGlobal",
				Interfaces: []string{"tunvless1", "eth3"},
				Check: &GroupCheck{
					Mode:        "url",
					URL:         "",
					IntervalSec: 0,
				},
			},
		},
		GlobalTarget: "pg:pg1",
		GroupLinks: map[string]string{
			"abcd0001": "pg1",
		},
	})

	if ext.ProxyGroups[0].Check == nil || ext.ProxyGroups[0].Check.IntervalSec != 3600 {
		t.Fatalf("expected IntervalSec clamped to 3600, got %+v", ext.ProxyGroups[0].Check)
	}
	if ext.ProxyGroups[0].Check.TimeoutMs != 60000 || ext.ProxyGroups[0].Check.FailThreshold != 20 || ext.ProxyGroups[0].Check.RecoverThreshold != 20 {
		t.Fatalf("expected TimeoutMs/thresholds clamped, got %+v", ext.ProxyGroups[0].Check)
	}
	if ext.ProxyGroups[1].Check == nil || ext.ProxyGroups[1].Check.IntervalSec != 0 {
		t.Fatalf("expected zero IntervalSec preserved, got %+v", ext.ProxyGroups[1].Check)
	}

	ext.ProxyGroups[0].Check.IntervalSec = 120
	groups := []Group{
		{
			ID:        "abcd0001",
			Name:      "Rule",
			Interface: GroupInterface{"tunvless0", "eth3"},
			Enable:    true,
			Check:     &GroupCheck{Mode: "url"},
		},
	}
	synced, changed := syncGroupsWithExt(groups, ext)
	if !changed {
		t.Fatal("expected syncGroupsWithExt to mark groups changed")
	}
	byID := make(map[string]Group)
	for _, g := range synced {
		byID[g.ID] = g
	}
	if got := byID["abcd0001"].Check; got == nil || got.IntervalSec != 120 || got.URL != "https://example.com/204" {
		t.Fatalf("unexpected synced rule group check: %+v", got)
	}
	if got := byID[globalGroupID].Check; got == nil || got.IntervalSec != 120 {
		t.Fatalf("unexpected synced global group check: %+v", got)
	}

	// A second pass over already synced groups must be a no-op (no reconcile churn).
	if _, again := syncGroupsWithExt(synced, ext); again {
		t.Fatal("expected second syncGroupsWithExt pass to report no change")
	}
}

func TestGroupCheckBoundsClampedForEveryGroup(t *testing.T) {
	low := normalizeProxyGroupCheck(&GroupCheck{Mode: "url", TimeoutMs: 50}, 2)
	if low.TimeoutMs != 100 {
		t.Fatalf("expected TimeoutMs 50 raised to 100, got %d", low.TimeoutMs)
	}
	unset := normalizeProxyGroupCheck(&GroupCheck{Mode: "url"}, 2)
	if unset.IntervalSec != 0 || unset.TimeoutMs != 0 || unset.FailThreshold != 0 || unset.RecoverThreshold != 0 {
		t.Fatalf("expected zero (unset) fields to stay zero, got %+v", unset)
	}

	// A multi-interface group with no matching proxy group still never reaches fircd out of range.
	groups := []Group{{
		ID:        "abcd0002",
		Name:      "Manual",
		Interface: GroupInterface{"tunvless7", "eth3"},
		Enable:    true,
		Check:     &GroupCheck{Mode: "url", IntervalSec: 7200, FailThreshold: 99},
	}}
	synced, changed := syncGroupsWithExt(groups, normalizeExtConfig(ExtConfig{}))
	if !changed {
		t.Fatal("expected out-of-range manual check to be clamped")
	}
	if got := synced[0].Check; got.IntervalSec != 3600 || got.FailThreshold != 20 {
		t.Fatalf("unexpected clamped manual check: %+v", got)
	}
}

// #1344: REDIRECT DNS с xfrms (без адреса) роняется ядром — такие интерфейсы в FEXT_DNS не идут,
// а правило xfrms, оставшееся от прошлой версии демона, снимается при сборке цепочки.
func TestServerDNSRedirectDropsXfrm(t *testing.T) {
	iptSt := newFakeIptablesState()
	SetExtIptablesRunner(iptSt.runner)
	defer SetExtIptablesRunner(nil)
	InvalidateOutputRoutingCache()
	stale := "-i xfrms2 -p udp -m udp --dport 53 -j REDIRECT --to-ports 3553"
	iptSt.mu.Lock()
	iptSt.natChains["PREROUTING"] = []string{"-j FEXT_DNS"}
	iptSt.natChains["FEXT_DNS"] = []string{stale}
	iptSt.mu.Unlock()

	in := []string{"xfrms2", "sstp+", "xfrms1"}
	if err := reconcileServerDNSRedirect(context.Background(), in); err != nil {
		t.Fatalf("reconcile: %v", err)
	}
	iptSt.mu.Lock()
	got := slices.Clone(iptSt.natChains["FEXT_DNS"])
	iptSt.mu.Unlock()
	want := []string{
		"-i sstp+ -p udp -m udp --dport 53 -j REDIRECT --to-ports 3553",
		"-i sstp+ -p tcp -m tcp --dport 53 -j REDIRECT --to-ports 3553",
	}
	if !slices.Equal(got, want) {
		t.Fatalf("FEXT_DNS = %q, want %q", got, want)
	}
	if !slices.Equal(in, []string{"xfrms2", "sstp+", "xfrms1"}) {
		t.Fatalf("input mutated: %v", in)
	}
}
