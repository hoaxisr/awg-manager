package fircmigrate

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/sys/iproute2"
)

// fakeRouter — маленькая модель netfilter, ip rule и ipset: команды меняют
// состояние так же, как на роутере, и отказывают там же (снять цепочку со
// ссылкой или правилами, уничтожить занятый набор, удалить отсутствующее).
type fakeRouter struct {
	t      *testing.T
	ipt    map[string][]string // "4/filter" → строки -N/-A, как в iptables -S
	rules  []string
	routes []string
	sets   []string
	calls  [][]string
}

var builtinChains = map[string][]string{
	"filter": {"INPUT", "FORWARD", "OUTPUT"},
	"nat":    {"PREROUTING", "INPUT", "OUTPUT", "POSTROUTING"},
	"mangle": {"PREROUTING", "INPUT", "FORWARD", "OUTPUT", "POSTROUTING"},
}

func newCleanRouter(t *testing.T) *fakeRouter {
	return &fakeRouter{t: t, ipt: map[string][]string{
		"4/filter": nil, "4/nat": nil, "4/mangle": nil, "6/filter": nil, "6/mangle": nil,
	}}
}

func fail(msg string) ([]byte, error) { return []byte(msg), errors.New("exit status 1") }

// noWarn — уборка без предупреждений: любое валит тест.
func noWarn(t *testing.T) func(string) {
	return func(m string) { t.Errorf("unexpected warning: %s", m) }
}

func (r *fakeRouter) run(_ context.Context, name string, args ...string) ([]byte, error) {
	r.calls = append(r.calls, append([]string{name}, args...))
	switch {
	case name == "iptables":
		return r.iptables("4", args)
	case strings.HasSuffix(name, "/ip6tables"):
		return r.iptables("6", args)
	case name == iproute2.Path:
		return r.ip(args)
	case name == "ip":
		// Голый ip у демона находится раньше в /bin:/sbin прошивки — это busybox,
		// он не принимает таблицы больше 255.
		if slices.Contains(args, "table") || slices.Contains(args, "lookup") {
			return fail("ip: invalid argument '" + legacyFakeIPTable + "' to 'table'")
		}
		return r.ip(args)
	case name == "ipset":
		return r.ipset(args)
	}
	r.t.Fatalf("unexpected command %s %v", name, args)
	return nil, nil
}

func (r *fakeRouter) chainExists(key, table, chain string) bool {
	return slices.Contains(builtinChains[table], chain) || slices.Contains(r.ipt[key], "-N "+chain)
}

func (r *fakeRouter) iptables(fam string, args []string) ([]byte, error) {
	if len(args) < 4 || args[0] != "-w" || args[1] != "-t" {
		r.t.Fatalf("iptables without -w -t: %v", args)
	}
	table, op, rest := args[2], args[3], args[4:]
	key := fam + "/" + table
	lines, ok := r.ipt[key]
	if !ok {
		return fail("iptables v1.8.7: can't initialize iptables table `" + table + "': Table does not exist")
	}
	switch op {
	case "-S":
		if len(rest) != 0 {
			r.t.Fatalf("unexpected -S with chain: %v", args)
		}
		var b strings.Builder
		for _, c := range builtinChains[table] {
			b.WriteString("-P " + c + " ACCEPT\n")
		}
		for _, l := range lines {
			b.WriteString(l + "\n")
		}
		return []byte(b.String()), nil
	case "-D":
		i := slices.Index(lines, "-A "+strings.Join(rest, " "))
		if i < 0 {
			return fail("iptables: Bad rule (does a matching rule exist in that chain?).")
		}
		r.ipt[key] = slices.Delete(lines, i, i+1)
		return nil, nil
	case "-F":
		chain := rest[0]
		if !r.chainExists(key, table, chain) {
			return fail("iptables: No chain/target/match by that name.")
		}
		r.ipt[key] = slices.DeleteFunc(lines, func(l string) bool { return strings.HasPrefix(l, "-A "+chain+" ") })
		return nil, nil
	case "-X":
		chain := rest[0]
		if !slices.Contains(lines, "-N "+chain) {
			return fail("iptables: No chain/target/match by that name.")
		}
		for _, l := range lines {
			if strings.HasPrefix(l, "-A "+chain+" ") {
				return fail("iptables: Directory not empty.")
			}
			if f := strings.Fields(l); len(f) > 1 && slices.Contains(f[2:], chain) {
				return fail("iptables: Too many links.")
			}
		}
		r.ipt[key] = slices.DeleteFunc(lines, func(l string) bool { return l == "-N "+chain })
		return nil, nil
	}
	r.t.Fatalf("unexpected iptables op %v", args)
	return nil, nil
}

func (r *fakeRouter) ip(args []string) ([]byte, error) {
	a := strings.Join(args, " ")
	switch {
	case a == "-4 rule show":
		return []byte(strings.Join(r.rules, "\n") + "\n"), nil
	case strings.HasPrefix(a, "-4 rule del pref ") && len(args) == 7 && args[5] == "lookup":
		for i, l := range r.rules {
			f := strings.Fields(l)
			if f[0] == args[4]+":" && strings.HasSuffix(l, "lookup "+args[6]) {
				r.rules = slices.Delete(r.rules, i, i+1)
				return nil, nil
			}
		}
		return fail("RTNETLINK answers: No such file or directory")
	case a == "-4 route show table 3553":
		if len(r.routes) == 0 {
			return nil, nil
		}
		return []byte(strings.Join(r.routes, "\n") + "\n"), nil
	case a == "-4 route flush table 3553":
		r.routes = nil
		return nil, nil
	}
	r.t.Fatalf("unexpected ip %v", args)
	return nil, nil
}

func (r *fakeRouter) ipset(args []string) ([]byte, error) {
	switch {
	case len(args) == 2 && args[0] == "list" && args[1] == "-n":
		return []byte(strings.Join(r.sets, "\n") + "\n"), nil
	case len(args) == 2 && args[0] == "destroy":
		for _, lines := range r.ipt {
			for _, l := range lines {
				if strings.Contains(l, "--match-set "+args[1]+" ") {
					return fail("ipset v7.11: Set cannot be destroyed: it is in use by a kernel component")
				}
			}
		}
		i := slices.Index(r.sets, args[1])
		if i < 0 {
			return fail("ipset v7.11: The set with the given name does not exist")
		}
		r.sets = slices.Delete(r.sets, i, i+1)
		return nil, nil
	}
	r.t.Fatalf("unexpected ipset %v", args)
	return nil, nil
}

func writeRooted(t *testing.T, root, path, body string) {
	t.Helper()
	p := filepath.Join(root, path)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
}

const quicReject = "-o tunvless+ -p udp -m udp --dport 443 -j REJECT --reject-with icmp-port-unreachable"

// dirtyRouter — роутер после прежнего рантайма: по строке на каждую строку таблицы
// п. 8 документа, плюс цепочки FIRC_* демона и чужой хук, которые обязаны выжить.
func dirtyRouter(t *testing.T) (*fakeRouter, string) {
	root := t.TempDir()
	r := newCleanRouter(t)
	r.ipt["4/filter"] = []string{
		"-N AWGM_CUTOVER_GUARD_FWD",
		"-N FIRC_OUT",
		"-N FIRC_POOLREJECT",
		"-A FORWARD -j AWGM_CUTOVER_GUARD_FWD",
		"-A FORWARD -j FIRC_POOLREJECT",
		"-A FORWARD " + quicReject,
		"-A FORWARD -j FIRC_OUT",
		"-A FORWARD -i br0 -j ACCEPT",
		"-A OUTPUT " + quicReject,
		"-A AWGM_CUTOVER_GUARD_FWD -i br+ -o br+ -j RETURN",
		"-A AWGM_CUTOVER_GUARD_FWD -p tcp -j REJECT --reject-with tcp-reset",
		"-A AWGM_CUTOVER_GUARD_FWD -j DROP",
		"-A FIRC_OUT -j RETURN",
		"-A FIRC_POOLREJECT -d 198.18.0.0/15 -j REJECT --reject-with icmp-port-unreachable",
	}
	r.ipt["4/nat"] = []string{
		"-N FEXT_DNAT",
		"-N FEXT_DNS",
		"-N FEXT_NOUT",
		"-N FEXT_REDIR",
		"-A PREROUTING -j FEXT_DNS",
		"-A OUTPUT -j FEXT_NOUT",
		"-A FEXT_DNAT -d 198.18.0.1/32 -p tcp -j DNAT --to-destination 127.0.0.1:1080",
		"-A FEXT_DNS -i br0 -p udp -m udp --dport 53 -j REDIRECT --to-ports 3553",
		"-A FEXT_NOUT -j FEXT_REDIR",
		"-A FEXT_REDIR -p tcp -j REDIRECT --to-ports 1080",
	}
	r.ipt["4/mangle"] = []string{
		"-N AWGM_CUTOVER_GUARD",
		"-N AWGM_CUTOVER_GUARD_PRE",
		"-N FEXT_MSS",
		"-N FEXT_OUT",
		"-N FEXT_a1b2c3d4",
		"-N FEXT_c100d001",
		"-N FIRC_MARK",
		"-A PREROUTING -j AWGM_CUTOVER_GUARD_PRE",
		"-A PREROUTING -j FIRC_MARK",
		"-A FORWARD -j AWGM_CUTOVER_GUARD",
		"-A FORWARD -j FEXT_MSS",
		"-A OUTPUT -j FEXT_OUT",
		"-A AWGM_CUTOVER_GUARD -j DROP",
		"-A AWGM_CUTOVER_GUARD_PRE -i br+ -p udp -m udp --dport 53 -j DROP",
		"-A FEXT_MSS -p tcp -m tcp --tcp-flags SYN,RST SYN -j TCPMSS --clamp-mss-to-pmtu",
		"-A FEXT_OUT -j FEXT_a1b2c3d4",
		"-A FEXT_a1b2c3d4 -j MARK --set-xmark 0xf1ec/0xffff",
		"-A FEXT_c100d001 -m set --match-set FEXT_CLOUD dst -j MARK --set-xmark 0x1/0x1",
		"-A FIRC_MARK -j RETURN",
	}
	r.ipt["6/filter"] = []string{
		"-N AWGM_CUTOVER_GUARD_FWD",
		"-N FIRC_POOLREJECT",
		"-A FORWARD -j AWGM_CUTOVER_GUARD_FWD",
		"-A FORWARD -j FIRC_POOLREJECT",
		"-A AWGM_CUTOVER_GUARD_FWD -j DROP",
		"-A FIRC_POOLREJECT -j REJECT --reject-with icmp6-port-unreachable",
	}
	r.rules = []string{
		"0:\tfrom all lookup local",
		"48:\tfrom all to 198.18.0.0/15 fwmark 0xf1ec/0xffff lookup 3553",
		"48:\tfrom all to 198.18.0.0/15 iif lo lookup 3553",
		"32766:\tfrom all lookup main",
	}
	r.routes = []string{"198.18.0.0/15 dev lo scope link src 192.168.1.1"}
	r.sets = []string{"FEXT_CLOUD", "FEXT_CLOUD_TMP", "FIRC_a1b2c3d4S4", "other"}

	writeRooted(t, root, "/opt/etc/ndm/netfilter.d/66-awgm-firc-ext.sh", "#!/bin/sh\n")
	writeRooted(t, root, "/opt/etc/ndm/netfilter.d/05-awgm-cutover-guard.sh", "#!/bin/sh\n")
	writeRooted(t, root, "/opt/etc/ndm/netfilter.d/50-awgm-tproxy.sh", "#!/bin/sh\n")
	writeRooted(t, root, "/opt/etc/awg-manager/firc-runtime-operation.json", "{}")
	writeRooted(t, root, "/opt/var/cache/awg-manager/firc-runtime/awgm-route.ipk", "x")
	writeRooted(t, root, "/opt/sbin/ip6tables", "")
	return r, root
}

func (r *fakeRouter) allLines() []string {
	var out []string
	for k, lines := range r.ipt {
		for _, l := range lines {
			out = append(out, k+" "+l)
		}
	}
	return out
}

func noLineContains(t *testing.T, lines []string, subs ...string) {
	t.Helper()
	for _, l := range lines {
		for _, s := range subs {
			if strings.Contains(l, s) {
				t.Errorf("left: %q", l)
			}
		}
	}
}

func exists(root, path string) bool {
	_, err := os.Lstat(filepath.Join(root, path))
	return err == nil
}

func TestSweep_RemovesEveryRowOfDesignTable(t *testing.T) {
	r, root := dirtyRouter(t)
	if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
		t.Fatalf("SweepLegacy: %v", err)
	}
	t.Run("FEXT chains and jumps in nat", func(t *testing.T) { noLineContains(t, r.ipt["4/nat"], "FEXT_") })
	t.Run("FEXT chains and jumps in mangle with group chain", func(t *testing.T) {
		noLineContains(t, r.ipt["4/mangle"], "FEXT_")
	})
	t.Run("cutover guards", func(t *testing.T) { noLineContains(t, r.allLines(), "AWGM_CUTOVER_GUARD") })
	t.Run("QUIC reject on tunvless in FORWARD and OUTPUT", func(t *testing.T) {
		noLineContains(t, r.ipt["4/filter"], "tunvless+")
	})
	t.Run("ip rule fwmark form", func(t *testing.T) { noLineContains(t, r.rules, "fwmark 0xf1ec/0xffff lookup 3553") })
	t.Run("ip rule iif lo form", func(t *testing.T) { noLineContains(t, r.rules, "iif lo lookup 3553") })
	t.Run("table 3553", func(t *testing.T) {
		if len(r.routes) != 0 {
			t.Errorf("routes left: %v", r.routes)
		}
	})
	t.Run("ipsets FEXT_CLOUD", func(t *testing.T) { noLineContains(t, r.sets, "FEXT_CLOUD") })
	t.Run("hook files", func(t *testing.T) {
		for _, p := range []string{"/opt/etc/ndm/netfilter.d/66-awgm-firc-ext.sh", "/opt/etc/ndm/netfilter.d/05-awgm-cutover-guard.sh"} {
			if exists(root, p) {
				t.Errorf("%s left", p)
			}
		}
	})
	t.Run("operation file", func(t *testing.T) {
		if exists(root, "/opt/etc/awg-manager/firc-runtime-operation.json") {
			t.Error("left")
		}
	})
	t.Run("cache dir", func(t *testing.T) {
		if exists(root, "/opt/var/cache/awg-manager/firc-runtime") {
			t.Error("left")
		}
	})
	t.Run("foreign rules kept", func(t *testing.T) {
		for _, want := range []string{"-A FORWARD -i br0 -j ACCEPT"} {
			if !slices.Contains(r.ipt["4/filter"], want) {
				t.Errorf("%q removed", want)
			}
		}
		if len(r.rules) != 2 || !slices.Contains(r.sets, "other") {
			t.Errorf("foreign rules or sets removed: %v %v", r.rules, r.sets)
		}
	})
}

func TestSweep_TouchesNoFircChains(t *testing.T) {
	r, root := dirtyRouter(t)
	if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
		t.Fatalf("SweepLegacy: %v", err)
	}
	if !slices.ContainsFunc(r.calls, func(c []string) bool { return slices.Contains(c, "-X") }) {
		t.Fatal("no chain removed: the guard below proves nothing")
	}
	for _, c := range r.calls {
		for _, a := range c {
			if strings.Contains(a, "FIRC_") {
				t.Errorf("command touches daemon object: %v", c)
			}
		}
	}
	for _, want := range []string{
		"4/filter -N FIRC_OUT", "4/filter -A FORWARD -j FIRC_OUT", "4/mangle -A PREROUTING -j FIRC_MARK", "4/mangle -A FIRC_MARK -j RETURN",
		"4/filter -N FIRC_POOLREJECT", "4/filter -A FORWARD -j FIRC_POOLREJECT",
		"6/filter -N FIRC_POOLREJECT", "6/filter -A FORWARD -j FIRC_POOLREJECT",
	} {
		if !slices.Contains(r.allLines(), want) {
			t.Errorf("%q removed", want)
		}
	}
	if !slices.Contains(r.sets, "FIRC_a1b2c3d4S4") {
		t.Error("daemon ipset removed")
	}
}

func TestSweep_TouchesNoOtherAwgmHooks(t *testing.T) {
	r, root := dirtyRouter(t)
	if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
		t.Fatalf("SweepLegacy: %v", err)
	}
	if exists(root, "/opt/etc/ndm/netfilter.d/66-awgm-firc-ext.sh") {
		t.Fatal("legacy hook left: the check below proves nothing")
	}
	if !exists(root, "/opt/etc/ndm/netfilter.d/50-awgm-tproxy.sh") {
		t.Error("50-awgm-tproxy.sh removed")
	}
}

func TestSweep_IdempotentOnCleanRouter(t *testing.T) {
	t.Run("clean router", func(t *testing.T) {
		r := newCleanRouter(t)
		root := t.TempDir()
		writeRooted(t, root, "/opt/sbin/ip6tables", "")
		if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
			t.Fatalf("SweepLegacy: %v", err)
		}
	})
	t.Run("second run", func(t *testing.T) {
		r, root := dirtyRouter(t)
		for i := range 2 {
			if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
				t.Fatalf("run %d: %v", i, err)
			}
		}
	})
	t.Run("everything vanished between read and removal", func(t *testing.T) {
		dirty, root := dirtyRouter(t)
		clean := newCleanRouter(t)
		run := func(ctx context.Context, name string, args ...string) ([]byte, error) {
			a := strings.Join(args, " ")
			if strings.Contains(a, " -S") || strings.HasSuffix(a, "show") || strings.Contains(a, "show table") || a == "list -n" {
				return dirty.run(ctx, name, args...)
			}
			return clean.run(ctx, name, args...)
		}
		if err := SweepLegacy(context.Background(), run, root, noWarn(t)); err != nil {
			t.Fatalf("missing objects must not fail the sweep: %v", err)
		}
		if len(clean.calls) == 0 {
			t.Fatal("no removal reached the router")
		}
	})
}

func TestSweep_ReportsRealFailure(t *testing.T) {
	r, root := dirtyRouter(t)
	run := func(ctx context.Context, name string, args ...string) ([]byte, error) {
		if name == "iptables" && slices.Contains(args, "-X") && slices.Contains(args, "FEXT_OUT") {
			return fail("iptables v1.8.7: can't initialize iptables table `mangle': Permission denied (you must be root)")
		}
		return r.run(ctx, name, args...)
	}
	err := SweepLegacy(context.Background(), run, root, noWarn(t))
	if err == nil || !strings.Contains(err.Error(), "FEXT_OUT") {
		t.Fatalf("want error naming FEXT_OUT, got %v", err)
	}
	noLineContains(t, r.ipt["4/nat"], "FEXT_")
}

func TestSweep_NoIp6tablesBinary(t *testing.T) {
	r, root := dirtyRouter(t)
	if err := os.Remove(filepath.Join(root, "/opt/sbin/ip6tables")); err != nil {
		t.Fatal(err)
	}
	if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
		t.Fatalf("SweepLegacy: %v", err)
	}
	for _, c := range r.calls {
		if strings.HasSuffix(c[0], "ip6tables") {
			t.Fatalf("ip6tables called without binary: %v", c)
		}
	}
	noLineContains(t, r.ipt["4/filter"], "AWGM_CUTOVER_GUARD_FWD")
	if !slices.Contains(r.ipt["6/filter"], "-N AWGM_CUTOVER_GUARD_FWD") {
		t.Error("v6 state changed without ip6tables")
	}
}

func TestLegacyLeft_ListsEachLeftover(t *testing.T) {
	r, root := dirtyRouter(t)
	writeRooted(t, root, "/opt/sbin/fircd", "")
	writeRooted(t, root, "/opt/sbin/tunvless", "")
	if err := os.MkdirAll(filepath.Join(root, "/opt/bin"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("/opt/sbin/fircd", filepath.Join(root, "/opt/bin/fircd")); err != nil {
		t.Fatal(err)
	}
	left := LegacyLeft(context.Background(), r.run, root)
	joined := strings.Join(left, "\n")
	for _, want := range []string{
		"/opt/etc/ndm/netfilter.d/66-awgm-firc-ext.sh",
		"/opt/etc/ndm/netfilter.d/05-awgm-cutover-guard.sh",
		"/opt/etc/awg-manager/firc-runtime-operation.json",
		"/opt/var/cache/awg-manager/firc-runtime",
		"/opt/sbin/fircd",
		"/opt/sbin/tunvless",
		"/opt/bin/fircd",
		"iptables -t nat: FEXT_DNS",
		"iptables -t nat: FEXT_REDIR",
		"iptables -t mangle: FEXT_a1b2c3d4",
		"iptables -t mangle: FEXT_c100d001",
		"iptables -t mangle: AWGM_CUTOVER_GUARD_PRE",
		"iptables -t filter: AWGM_CUTOVER_GUARD_FWD",
		"ip6tables -t filter: AWGM_CUTOVER_GUARD_FWD",
		"iptables -t filter: -A OUTPUT " + quicReject,
		"fwmark 0xf1ec/0xffff lookup 3553",
		"iif lo lookup 3553",
		"table 3553: 198.18.0.0/15",
		"ipset FEXT_CLOUD",
		"ipset FEXT_CLOUD_TMP",
	} {
		if !strings.Contains(joined, want) {
			t.Errorf("missing %q in:\n%s", want, joined)
		}
	}
	noLineContains(t, left, "FIRC_", "50-awgm-tproxy", "lookup main", "other")
}

func TestIsMissing(t *testing.T) {
	exit1, exit4 := errors.New("exit status 1"), errors.New("exit status 4")
	for _, c := range []struct {
		out  string
		err  error
		want bool
	}{
		{"iptables: No chain/target/match by that name.", exit1, true},
		{"iptables: Bad rule (does a matching rule exist in that chain?).", exit1, true},
		{"ipset v7.11: The set with the given name does not exist", exit1, true},
		{"RTNETLINK answers: No such file or directory", exit1, true},
		{"iptables: No chain/target/match by that name.", exit4, false},
		{"Fatal: can't open lock file /run/xtables.lock: No such file or directory", exit1, false},
		{"Another app is currently holding the xtables lock: Resource temporarily unavailable; chain does not exist", exit1, false},
		{"iptables: Bad rule. Permission denied (you must be root)", exit1, false},
		{"access denied: no such file or directory", exit1, false},
		{"iptables: Too many links.", exit1, false},
	} {
		if got := isMissing(c.out, c.err); got != c.want {
			t.Errorf("isMissing(%q, %v) = %v, want %v", c.out, c.err, got, c.want)
		}
	}
}

func TestSweep_LockedRemovalIsAnError(t *testing.T) {
	r, root := dirtyRouter(t)
	run := func(ctx context.Context, name string, args ...string) ([]byte, error) {
		if name == "iptables" && slices.Contains(args, "-X") && slices.Contains(args, "FEXT_OUT") {
			return []byte("iptables: No chain/target/match by that name."), errors.New("exit status 4")
		}
		return r.run(ctx, name, args...)
	}
	if err := SweepLegacy(context.Background(), run, root, noWarn(t)); err == nil || !strings.Contains(err.Error(), "FEXT_OUT") {
		t.Fatalf("want error naming FEXT_OUT, got %v", err)
	}
}

func TestSweep_Ip6tablesRead(t *testing.T) {
	t.Run("table absent is skipped", func(t *testing.T) {
		r, root := dirtyRouter(t)
		delete(r.ipt, "6/mangle")
		if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
			t.Fatalf("SweepLegacy: %v", err)
		}
		noLineContains(t, r.ipt["6/filter"], "AWGM_CUTOVER_GUARD")
		if left := LegacyLeft(context.Background(), r.run, root); len(left) != 0 {
			t.Fatalf("left: %v", left)
		}
	})
	// v6 — best-effort, как в прежнем рантайме (runBestEffortIP6Tables): отказ
	// ip6tables на роутере без IPv6 не должен валить cutover и выключать AWGM Route.
	// N-5: ядро без IPv6 — не отказ, а «таблицы нет»: уборка идёт на каждом
	// старте панели, предупреждение там — шум без действия.
	t.Run("no IPv6 is skipped silently", func(t *testing.T) {
		r, root := dirtyRouter(t)
		run := func(ctx context.Context, name string, args ...string) ([]byte, error) {
			if strings.HasSuffix(name, "/ip6tables") {
				return fail("ip6tables v1.4.21: can't initialize ip6tables table `filter': Address family not supported by protocol")
			}
			return r.run(ctx, name, args...)
		}
		if err := SweepLegacy(context.Background(), run, root, noWarn(t)); err != nil {
			t.Fatalf("SweepLegacy: %v", err)
		}
		noLineContains(t, r.ipt["4/filter"], "AWGM_CUTOVER_GUARD")
	})
	t.Run("other read failure only warns", func(t *testing.T) {
		r, root := dirtyRouter(t)
		run := func(ctx context.Context, name string, args ...string) ([]byte, error) {
			if strings.HasSuffix(name, "/ip6tables") && slices.Contains(args, "-S") && slices.Contains(args, "mangle") {
				return fail("ip6tables v1.4.21: can't initialize ip6tables table `mangle': Permission denied (you must be root)")
			}
			return r.run(ctx, name, args...)
		}
		var warns []string
		if err := SweepLegacy(context.Background(), run, root, func(m string) { warns = append(warns, m) }); err != nil {
			t.Fatalf("v6 read failure failed the sweep: %v", err)
		}
		if len(warns) != 1 || !strings.Contains(warns[0], "ip6tables -t mangle") {
			t.Fatalf("warns = %v", warns)
		}
		noLineContains(t, r.ipt["6/filter"], "AWGM_CUTOVER_GUARD")
		left := LegacyLeft(context.Background(), run, root)
		if !slices.ContainsFunc(left, func(s string) bool {
			return strings.HasPrefix(s, "unreadable: ") && strings.Contains(s, "ip6tables -t mangle")
		}) {
			t.Fatalf("v6 read failure not reported: %v", left)
		}
	})
	t.Run("removal failure only warns", func(t *testing.T) {
		r, root := dirtyRouter(t)
		run := func(ctx context.Context, name string, args ...string) ([]byte, error) {
			if strings.HasSuffix(name, "/ip6tables") && slices.Contains(args, "-X") {
				return fail("ip6tables: Permission denied (you must be root)")
			}
			return r.run(ctx, name, args...)
		}
		var warns []string
		if err := SweepLegacy(context.Background(), run, root, func(m string) { warns = append(warns, m) }); err != nil {
			t.Fatalf("v6 removal failure failed the sweep: %v", err)
		}
		if len(warns) == 0 || !strings.Contains(warns[0], "ip6tables") {
			t.Fatalf("warns = %v", warns)
		}
		noLineContains(t, r.ipt["4/filter"], "AWGM_CUTOVER_GUARD")
	})
}

func TestLegacyLeft_RegularFircdIsNotLegacy(t *testing.T) {
	r := newCleanRouter(t)
	root := t.TempDir()
	writeRooted(t, root, "/opt/bin/fircd", "")
	if left := LegacyLeft(context.Background(), r.run, root); len(left) != 0 {
		t.Fatalf("package firc binary reported as leftover: %v", left)
	}
}

func TestLegacyLeft_UnreadableStateIsNotClean(t *testing.T) {
	root := t.TempDir()
	run := func(context.Context, string, ...string) ([]byte, error) {
		return fail("iptables: Permission denied")
	}
	if left := LegacyLeft(context.Background(), run, root); len(left) == 0 {
		t.Fatal("failed reads reported as clean")
	}
}

func TestLegacyLeft_EmptyAfterSweep(t *testing.T) {
	r, root := dirtyRouter(t)
	if len(LegacyLeft(context.Background(), r.run, root)) == 0 {
		t.Fatal("dirty router reported clean")
	}
	if err := SweepLegacy(context.Background(), r.run, root, noWarn(t)); err != nil {
		t.Fatalf("SweepLegacy: %v", err)
	}
	if left := LegacyLeft(context.Background(), r.run, root); len(left) != 0 {
		t.Fatalf("left after sweep: %v", left)
	}
}
