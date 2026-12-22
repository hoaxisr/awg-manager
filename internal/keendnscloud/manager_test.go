package keendnscloud

import (
	"context"
	"errors"
	"net/netip"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

type fakeHost struct {
	cmds   []string
	up     map[string]bool
	resets int
}

func (f *fakeHost) deps(hook string) Deps {
	return Deps{
		Run: func(_ context.Context, stdin, name string, args ...string) error {
			c := filepath.Base(name) + " " + strings.Join(args, " ")
			if stdin != "" {
				c += " <<stdin"
			}
			f.cmds = append(f.cmds, c)
			if slices.Contains(args, "-C") {
				return errors.New("no such rule") // переходов ещё нет
			}
			return nil
		},
		Relays: func(context.Context) ([]netip.Addr, []string, error) {
			return []netip.Addr{netip.MustParseAddr("95.213.212.50"), netip.MustParseAddr("203.0.113.9")}, nil, nil
		},
		Lookup: func(context.Context, string) ([]netip.Addr, error) {
			return []netip.Addr{netip.MustParseAddr("82.202.219.1"), netip.MustParseAddr("10.0.0.1")}, nil
		},
		ResetAgent: func(context.Context) { f.resets++ },
		Usable:     func(n string) bool { return f.up[n] },
		HookPath:   hook,
	}
}

func (f *fakeHost) has(t *testing.T, want string) {
	t.Helper()
	if !slices.ContainsFunc(f.cmds, func(c string) bool { return strings.Contains(c, want) }) {
		t.Errorf("missing %q in\n%s", want, strings.Join(f.cmds, "\n"))
	}
}

func TestAddresses(t *testing.T) {
	got := addresses([]netip.Addr{
		netip.MustParseAddr("95.213.212.50"), // внутри подсети облака
		netip.MustParseAddr("82.202.219.1"),  // вне — отдельным адресом
		netip.MustParseAddr("192.168.1.1"),   // частный — отброшен
		netip.MustParseAddr("82.202.219.1"),  // дубль
	})
	if !slices.Contains(got, "82.202.219.1") || slices.Contains(got, "95.213.212.50") || slices.Contains(got, "192.168.1.1") {
		t.Errorf("addresses = %v", got)
	}
	if len(got) != len(staticSubnets)+1 || slices.Contains(got, "82.202.0.0/16") {
		t.Errorf("unexpected set size or broad subnet: %v", got)
	}
}

func TestApply_InstallsRulesAndRoute(t *testing.T) {
	hook := filepath.Join(t.TempDir(), "52-awgm-keendns.sh")
	f := &fakeHost{up: map[string]bool{"opkgtun10": true}}
	m := New(f.deps(hook))
	if err := m.Apply(context.Background(), Config{Enabled: true, Interface: "opkgtun10"}); err != nil {
		t.Fatal(err)
	}
	f.has(t, "ipset swap AWGM_KDNS_TMP AWGM_KDNS")
	f.has(t, "iptables -w -t mangle -A AWGM_KDNS -m conntrack --ctstate NEW -m set --match-set AWGM_KDNS dst -j MARK --set-xmark 0x80000000/0x80000000")
	f.has(t, "iptables -w -t nat -A AWGM_KDNS_NAT -o opkgtun10 -m mark --mark 0x80000000/0x80000000 -j MASQUERADE")
	f.has(t, "iptables -w -t mangle -I OUTPUT 1 -j AWGM_KDNS")
	f.has(t, "ip -4 rule add pref 1095 fwmark 0x80000000/0x80000000 lookup 1095")
	f.has(t, "ip -4 route replace default dev opkgtun10 table 1095")
	f.has(t, "conntrack -D -d 95.213.212.0 --mask-dst 255.255.255.0")
	if f.resets != 1 {
		t.Errorf("agent resets = %d", f.resets)
	}
	script, err := os.ReadFile(hook)
	if err != nil || !strings.Contains(string(script), "-o opkgtun10 -m mark") {
		t.Errorf("hook not written: %v", err)
	}
	st := m.Status()
	if !st.Enabled || !st.Active || st.Addresses != len(staticSubnets)+2 {
		t.Errorf("status = %+v", st)
	}
}

func TestSyncRoute_FallbackAndBack(t *testing.T) {
	f := &fakeHost{up: map[string]bool{"nwg1": true}}
	m := New(f.deps(""))
	if err := m.Apply(context.Background(), Config{Enabled: true, Interface: "nwg1"}); err != nil {
		t.Fatal(err)
	}
	f.up["nwg1"] = false
	m.mu.Lock()
	m.syncRouteLocked(context.Background(), false)
	m.mu.Unlock()
	if m.Status().Active || f.resets != 2 {
		t.Errorf("down: status=%+v resets=%d", m.Status(), f.resets)
	}
	f.up["nwg1"], f.cmds = true, nil
	m.mu.Lock()
	m.syncRouteLocked(context.Background(), false)
	m.mu.Unlock()
	f.has(t, "ip -4 route replace default dev nwg1 table 1095")
	if !m.Status().Active || f.resets != 3 {
		t.Errorf("up again: status=%+v resets=%d", m.Status(), f.resets)
	}
}

func TestApply_DisableTearsDown(t *testing.T) {
	hook := filepath.Join(t.TempDir(), "hook.sh")
	f := &fakeHost{up: map[string]bool{"t2s0": true}}
	m := New(f.deps(hook))
	ctx := context.Background()
	if err := m.Apply(ctx, Config{Enabled: true, Interface: "t2s0"}); err != nil {
		t.Fatal(err)
	}
	f.cmds = nil
	if err := m.Apply(ctx, Config{Enabled: false, Interface: "t2s0"}); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"iptables -w -t mangle -D OUTPUT -j AWGM_KDNS", "iptables -w -t nat -X AWGM_KDNS_NAT",
		"ip -4 rule del pref 1095", "ip -4 route flush table 1095", "ipset destroy AWGM_KDNS",
	} {
		f.has(t, want)
	}
	if _, err := os.Stat(hook); !os.IsNotExist(err) {
		t.Error("hook left behind")
	}
	if m.Status().Enabled {
		t.Error("still enabled")
	}
	f.cmds = nil
	if err := m.Apply(ctx, Config{}); err != nil || len(f.cmds) != 0 {
		t.Errorf("disabling twice touched the router: %v", f.cmds)
	}
}

func TestHookScript(t *testing.T) {
	s := hookScript("tunvless0")
	for _, want := range []string{
		`[ "$type" = "ip6tables" ] && exit 0`,
		`"$IPT" -w -t mangle -A AWGM_KDNS -m conntrack --ctstate NEW`,
		`"$IPT" -w -t nat -A AWGM_KDNS_NAT -o tunvless0`,
		`"$IPT" -w -t nat -C POSTROUTING -j AWGM_KDNS_NAT 2>/dev/null || "$IPT" -w -t nat -I POSTROUTING 1 -j AWGM_KDNS_NAT`,
	} {
		if !strings.Contains(s, want) {
			t.Errorf("hook lacks %q:\n%s", want, s)
		}
	}
}

// Выход потерял пригодность, оставаясь поднятым: маршрут снимает сам модуль.
func TestSyncRoute_FlushesRouteWhenUnusable(t *testing.T) {
	f := &fakeHost{up: map[string]bool{"nwg1": true}}
	m := New(f.deps(""))
	if err := m.Apply(context.Background(), Config{Enabled: true, Interface: "nwg1"}); err != nil {
		t.Fatal(err)
	}
	f.up["nwg1"], f.cmds = false, nil
	m.mu.Lock()
	m.ticks = 1 // не тик сверки
	m.syncRouteLocked(context.Background(), false)
	m.mu.Unlock()
	f.has(t, "ip -4 route flush table 1095")
}

// Смена выхода на лежащий: маршрут прежнего снят до смены NAT.
func TestApply_SwitchToDownIfaceDropsOldRoute(t *testing.T) {
	f := &fakeHost{up: map[string]bool{"nwg1": true}}
	m := New(f.deps(""))
	ctx := context.Background()
	if err := m.Apply(ctx, Config{Enabled: true, Interface: "nwg1"}); err != nil {
		t.Fatal(err)
	}
	f.cmds = nil
	if err := m.Apply(ctx, Config{Enabled: true, Interface: "nwg2"}); err != nil {
		t.Fatal(err)
	}
	flush := slices.Index(f.cmds, "ip -4 route flush table 1095")
	nat := slices.IndexFunc(f.cmds, func(c string) bool { return strings.Contains(c, "-A AWGM_KDNS_NAT -o nwg2") })
	if flush < 0 || nat < 0 || flush > nat {
		t.Errorf("flush=%d nat=%d\n%s", flush, nat, strings.Join(f.cmds, "\n"))
	}
	if slices.ContainsFunc(f.cmds, func(c string) bool { return strings.Contains(c, "route replace") }) {
		t.Error("route to a down exit")
	}
}

// Выключение сразу после старта снимает следы прошлого запуска.
func TestApply_DisableAfterRestartTearsDown(t *testing.T) {
	f := &fakeHost{}
	m := New(f.deps(""))
	if err := m.Apply(context.Background(), Config{}); err != nil {
		t.Fatal(err)
	}
	f.has(t, "iptables -w -t mangle -D OUTPUT -j AWGM_KDNS")
	f.has(t, "ipset destroy AWGM_KDNS")
}

func TestApply_RejectsBadInterface(t *testing.T) {
	f := &fakeHost{}
	m := New(f.deps(""))
	for _, name := range []string{"a;reboot", "eth0 ", "x$(id)", "toolongname12345"} {
		if err := m.Apply(context.Background(), Config{Enabled: true, Interface: name + "x"}); !errors.Is(err, ErrBadInterface) {
			t.Errorf("%q: %v", name, err)
		}
	}
	if len(f.cmds) != 0 {
		t.Errorf("touched the router: %v", f.cmds)
	}
}

// Перезапуск панели с тем же выходом не сбрасывает облако.
// routerIP отвечает как ip на KeeneticOS 5.2: «rule show» аргументов не принимает.
func routerIP(rule string) func(context.Context, string, ...string) (string, error) {
	return func(_ context.Context, _ string, args ...string) (string, error) {
		if !slices.Equal(args, []string{"-4", "rule", "show"}) {
			return "", errors.New(`"ip rule show" does not take any arguments.`)
		}
		return "0:\tfrom all lookup local \n" + rule + "32766:\tfrom all lookup main \n", nil
	}
}

func TestApply_RestartSameIfaceKeepsFlows(t *testing.T) {
	hook := filepath.Join(t.TempDir(), "hook.sh")
	if err := os.WriteFile(hook, []byte(hookScript("nwg1")), 0o755); err != nil {
		t.Fatal(err)
	}
	f := &fakeHost{up: map[string]bool{"nwg1": true}}
	d := f.deps(hook)
	d.Output = routerIP("1095:\tfrom all fwmark 0x80000000/0x80000000 lookup 1095 \n")
	m := New(d)
	if err := m.Apply(context.Background(), Config{Enabled: true, Interface: "nwg1"}); err != nil {
		t.Fatal(err)
	}
	if f.resets != 0 || slices.ContainsFunc(f.cmds, func(c string) bool { return strings.HasPrefix(c, "conntrack") }) {
		t.Errorf("flows reset on restart: resets=%d", f.resets)
	}
	if slices.ContainsFunc(f.cmds, func(c string) bool { return strings.Contains(c, "rule add") || strings.Contains(c, "rule del") }) {
		t.Errorf("standing rule replaced: %v", f.cmds)
	}
}

// Перезагрузка роутера: файл хука на месте, правил нет. Облако успело
// соединиться мимо туннеля — эти потоки сбрасываются.
func TestApply_RouterRebootSameIfaceResetsFlows(t *testing.T) {
	hook := filepath.Join(t.TempDir(), "hook.sh")
	if err := os.WriteFile(hook, []byte(hookScript("nwg1")), 0o755); err != nil {
		t.Fatal(err)
	}
	f := &fakeHost{up: map[string]bool{"nwg1": true}}
	d := f.deps(hook)
	d.Output = routerIP("")
	m := New(d)
	if err := m.Apply(context.Background(), Config{Enabled: true, Interface: "nwg1"}); err != nil {
		t.Fatal(err)
	}
	if f.resets != 1 || !slices.ContainsFunc(f.cmds, func(c string) bool { return strings.HasPrefix(c, "conntrack -D") }) {
		t.Errorf("flows kept after reboot: resets=%d", f.resets)
	}
}

// F990: сбой источника не сужает набор — берётся прошлый успешный ответ.
func TestCollect_KeepsLastGoodOnSourceError(t *testing.T) {
	fail := false
	m := New(Deps{
		Relays: func(context.Context) ([]netip.Addr, []string, error) {
			if fail {
				return nil, nil, errors.New("rci")
			}
			return []netip.Addr{netip.MustParseAddr("203.0.113.70")}, nil, nil
		},
		Lookup: func(_ context.Context, host string) ([]netip.Addr, error) {
			if fail {
				return nil, errors.New("dns")
			}
			if host == "broker.keenetic.cloud" {
				return []netip.Addr{netip.MustParseAddr("82.202.219.1")}, nil
			}
			return nil, nil
		},
	})
	first := m.collect(context.Background())
	fail = true
	second := m.collect(context.Background())
	for _, want := range []string{"203.0.113.70", "82.202.219.1"} {
		if !slices.Contains(first, want) || !slices.Contains(second, want) {
			t.Errorf("%s: первый сбор %v, после сбоя %v", want, first, second)
		}
	}
}

// F990: реле, известное только по имени target, разрешается и попадает в набор.
func TestCollect_ResolvesRelayNames(t *testing.T) {
	m := New(Deps{
		Relays: func(context.Context) ([]netip.Addr, []string, error) {
			return nil, []string{"relay7.keenetic.cloud"}, nil
		},
		Lookup: func(_ context.Context, host string) ([]netip.Addr, error) {
			if host == "relay7.keenetic.cloud" {
				return []netip.Addr{netip.MustParseAddr("203.0.113.71")}, nil
			}
			return nil, nil
		},
	})
	if got := m.collect(context.Background()); !slices.Contains(got, "203.0.113.71") {
		t.Errorf("имя реле не разрешено: %v", got)
	}
}

// Реле, ушедшее из успешного ответа NDMS, выпадает вместе с адресом: прошлый
// ответ держится только на сбое источника, а не копится.
func TestCollect_DropsRelayGoneFromAnswer(t *testing.T) {
	names := []string{"relay7.keenetic.cloud"}
	m := New(Deps{
		Relays: func(context.Context) ([]netip.Addr, []string, error) { return nil, names, nil },
		Lookup: func(_ context.Context, host string) ([]netip.Addr, error) {
			if host == "relay7.keenetic.cloud" {
				return []netip.Addr{netip.MustParseAddr("203.0.113.71")}, nil
			}
			return nil, nil
		},
	})
	m.collect(context.Background())
	names = nil
	if got := m.collect(context.Background()); slices.Contains(got, "203.0.113.71") {
		t.Errorf("ушедшее реле осталось в наборе: %v", got)
	}
}

// Адреса облака идут в набор рядом с реле и с тем же отбором; отказ одного
// источника не трогает остальные и не стирает его прошлый ответ.
func TestCollect_CloudTargets(t *testing.T) {
	addr := netip.MustParseAddr
	var relayErr, cloudErr error
	relays := []netip.Addr{addr("203.0.113.70")}
	m := New(Deps{
		Relays: func(context.Context) ([]netip.Addr, []string, error) { return relays, nil, relayErr },
		CloudTargets: func(context.Context) ([]netip.Addr, error) {
			if cloudErr != nil {
				return nil, cloudErr
			}
			return []netip.Addr{addr("203.0.113.1"), addr("192.168.1.1"), addr("198.18.0.5"), addr("2001:db8::1")}, nil
		},
	})
	check := func(step string, want ...string) {
		t.Helper()
		got := slices.DeleteFunc(m.collect(context.Background()), func(s string) bool { return slices.Contains(staticSubnets, s) })
		if !slices.Equal(got, want) {
			t.Errorf("%s: %v, ждали %v", step, got, want)
		}
	}
	relayErr = errors.New("rci")
	check("реле молчат", "203.0.113.1")
	relayErr, cloudErr = nil, errors.New("rci")
	check("облако молчит", "203.0.113.1", "203.0.113.70")
	relays = nil
	check("реле ушло, облако молчит", "203.0.113.1")
}
