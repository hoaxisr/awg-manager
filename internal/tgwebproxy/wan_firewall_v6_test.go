package tgwebproxy

import (
	"errors"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
)

func TestListenDirectDualStack(t *testing.T) {
	lis, err := listenDirectDualStack(0)
	if err != nil {
		t.Fatalf("listenDirectDualStack(0): %v", err)
	}
	defer lis.Close()

	tcpAddr, ok := lis.Addr().(*net.TCPAddr)
	if !ok || tcpAddr.Port <= 0 {
		t.Fatalf("unexpected listener addr: %v", lis.Addr())
	}

	done := make(chan struct{})
	go func() {
		defer close(done)
		for {
			c, err := lis.Accept()
			if err != nil {
				return
			}
			_ = c.Close()
		}
	}()

	portStr := strconv.Itoa(tcpAddr.Port)

	// IPv4 loopback must always succeed (LAN Wi-Fi / IPv4 WAN compatibility).
	c4, err := net.DialTimeout("tcp4", net.JoinHostPort("127.0.0.1", portStr), time.Second)
	if err != nil {
		t.Fatalf("dial tcp4 loopback to dual-stack listener failed: %v", err)
	}
	_ = c4.Close()

	// If listener bound wildcard IPv6, IPv6 loopback must also succeed.
	if tcpAddr.IP != nil && tcpAddr.IP.To4() == nil {
		c6, err := net.DialTimeout("tcp6", net.JoinHostPort("::1", portStr), time.Second)
		if err != nil {
			t.Fatalf("dial tcp6 loopback to dual-stack listener failed: %v", err)
		}
		_ = c6.Close()
	}

	_ = lis.Close()
	<-done
}

func TestRenderDirectWANHook_IPv6Execution(t *testing.T) {
	if _, err := exec.LookPath("/bin/sh"); err != nil {
		t.Skip("/bin/sh unavailable")
	}

	tmp := t.TempDir()
	hookPath := filepath.Join(tmp, "68-awgm-tg-mtproto-wan.sh")
	logPath := filepath.Join(tmp, "ip6tables.log")
	mockIp6t := filepath.Join(tmp, "ip6tables")

	hook := renderDirectWANHook(8443)
	if err := os.WriteFile(hookPath, []byte(hook), 0755); err != nil {
		t.Fatal(err)
	}

	// 1. With ip6tables present and public IPv6 WAN eth3 -> inserts rule on eth3 only.
	mockScript := `#!/bin/sh
echo "$*" >> "` + logPath + `"
case " $* " in
  *" -L _NDM_IP_PUBLIC "*) exit 0 ;;
  *" -S _NDM_INPUT "*)
    cat <<'EOFRULES'
-N _NDM_INPUT
-A _NDM_INPUT -i eth3 -m set --match-set _NDM_I6AL_eth3 dst -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br0 -m set --match-set _NDM_I6AL_br0 dst -m ndmslin --slin 1 (private) -j _NDM_IP_PRIVATE
-A _NDM_INPUT -i nwg2 -m set --match-set _NDM_I6AL_nwg2 dst -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
EOFRULES
    exit 0
    ;;
  *" -C _NDM_IP_PUBLIC "*) exit 1 ;;
  *" -I _NDM_IP_PUBLIC 1 "*) exit 0 ;;
esac
exit 0
`
	if err := os.WriteFile(mockIp6t, []byte(mockScript), 0755); err != nil {
		t.Fatal(err)
	}

	cmd := exec.Command("/bin/sh", hookPath)
	cmd.Env = []string{
		"PATH=" + tmp + ":" + os.Getenv("PATH"),
		"type=ip6tables",
		"table=filter",
		"AWGM_SYNC=1",
	}
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("executing hook for type=ip6tables failed: %v\n%s", err, string(out))
	}
	loggedBytes, err := os.ReadFile(logPath)
	if err != nil {
		t.Fatal(err)
	}
	logged := string(loggedBytes)
	wantRule := "-I _NDM_IP_PUBLIC 1 -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT"
	if !strings.Contains(logged, wantRule) {
		t.Fatalf("expected ip6tables hook to insert %q, got:\n%s", wantRule, logged)
	}
	for _, bad := range []string{"-i br0", "-i nwg2"} {
		if strings.Contains(logged, bad) {
			t.Fatalf("ip6tables hook must NOT insert %q, got:\n%s", bad, logged)
		}
	}

	// 2. When _NDM_IP_PUBLIC is missing under type=ip6tables (even with AWGM_SYNC=1), hook exits 0 (best-effort).
	noChainScript := `#!/bin/sh
exit 1
`
	if err := os.WriteFile(mockIp6t, []byte(noChainScript), 0755); err != nil {
		t.Fatal(err)
	}
	cmd2 := exec.Command("/bin/sh", hookPath)
	cmd2.Env = []string{
		"PATH=" + tmp + ":" + os.Getenv("PATH"),
		"type=ip6tables",
		"table=filter",
		"AWGM_SYNC=1",
	}
	if out, err := cmd2.CombinedOutput(); err != nil {
		t.Fatalf("expected best-effort exit 0 for type=ip6tables without chain, got %v: %s", err, string(out))
	}
}

func TestSyncAndCheckDirectWANFirewallV6(t *testing.T) {
	tmp := t.TempDir()
	nfDir := filepath.Join(tmp, "netfilter.d")
	hookPath := filepath.Join(nfDir, "68-awgm-tg-mtproto-wan.sh")
	if err := os.MkdirAll(nfDir, 0755); err != nil {
		t.Fatal(err)
	}

	var shTypes []string
	var v6Deletes [][]string
	v6PubRules := "-A _NDM_IP_PUBLIC -i eth3 -s ::/0 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n"
	v6NDMInput := "-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC\n"
	v4NDMInput := "-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC\n"

	stubDirectWANSeams(t, nfDir, hookPath, func(env []string, name string, args ...string) ([]byte, error) {
		if name == "/bin/sh" {
			for _, kv := range env {
				if strings.HasPrefix(kv, "type=") {
					shTypes = append(shTypes, kv)
				}
			}
			return nil, nil
		}
		if name == "ip6tables" {
			if len(args) >= 4 && args[2] == "-S" {
				switch args[3] {
				case "_NDM_INPUT":
					return []byte(v6NDMInput), nil
				case "_NDM_IP_PUBLIC":
					return []byte(v6PubRules), nil
				default:
					return []byte("-P INPUT DROP\n"), nil
				}
			}
			if len(args) >= 3 && args[2] == "-D" {
				v6Deletes = append(v6Deletes, append([]string(nil), args...))
			}
			return nil, nil
		}
		if len(args) >= 4 && args[2] == "-S" {
			if args[3] == "_NDM_INPUT" {
				return []byte(v4NDMInput), nil
			}
			return []byte("-P _NDM_IP_PUBLIC RETURN\n"), nil
		}
		return nil, nil
	})
	directWANIp6tablesBin = func() string { return "ip6tables" }

	// 1. Enable on 8443 runs both iptables and ip6tables hooks.
	if err := SyncDirectWANFirewall(8443, true); err != nil {
		t.Fatalf("SyncDirectWANFirewall(8443, true): %v", err)
	}
	if len(shTypes) != 2 || shTypes[0] != "type=iptables" || shTypes[1] != "type=ip6tables" {
		t.Fatalf("expected hook runs for iptables + ip6tables, got %v", shTypes)
	}

	// 2. CheckDirectWANFirewallV6 recognizes ::/0 WAN rule as Open and missing port as Closed.
	if st, err := CheckDirectWANFirewallV6(8443); err != nil || st != DirectWANFirewallOpen {
		t.Fatalf("expected CheckDirectWANFirewallV6(8443)=open, got state=%q err=%v", st, err)
	}
	if st, err := CheckDirectWANFirewallV6(9443); err != nil || st != DirectWANFirewallClosed {
		t.Fatalf("expected CheckDirectWANFirewallV6(9443)=closed, got state=%q err=%v", st, err)
	}

	// 3. Port change 8443 -> 9443 deletes stale ip6tables 8443 rule.
	v6Deletes = nil
	if err := SyncDirectWANFirewall(9443, true); err != nil {
		t.Fatalf("SyncDirectWANFirewall(9443, true): %v", err)
	}
	if len(v6Deletes) != 1 || !strings.Contains(strings.Join(v6Deletes[0], " "), "8443") {
		t.Fatalf("expected stale ip6tables 8443 rule deleted, got %+v", v6Deletes)
	}

	// 4. Disable deletes ip6tables rule too.
	v6Deletes = nil
	if err := SyncDirectWANFirewall(0, false); err != nil {
		t.Fatalf("SyncDirectWANFirewall(0, false): %v", err)
	}
	if len(v6Deletes) != 1 {
		t.Fatalf("expected ip6tables rule deleted on disable, got %+v", v6Deletes)
	}

	// 5. IPv6 failure must never break IPv4 enable.
	stubDirectWANSeams(t, nfDir, hookPath, func(env []string, name string, args ...string) ([]byte, error) {
		if name == "ip6tables" {
			return []byte("ip6tables failed"), errors.New("exit status 1")
		}
		if name == "/bin/sh" {
			return nil, nil
		}
		if len(args) >= 4 && args[2] == "-S" && args[3] == "_NDM_INPUT" {
			return []byte(v4NDMInput), nil
		}
		return []byte("-P _NDM_IP_PUBLIC RETURN\n"), nil
	})
	directWANIp6tablesBin = func() string { return "ip6tables" }
	if err := SyncDirectWANFirewall(8443, true); err != nil {
		t.Fatalf("ip6tables failure must not fail IPv4 SyncDirectWANFirewall: %v", err)
	}

	// 6. Missing ip6tables binary -> CheckDirectWANFirewallV6 returns NotApplicable.
	directWANIp6tablesBin = func() string { return "" }
	if st, err := CheckDirectWANFirewallV6(8443); err != nil || st != DirectWANFirewallNotApplicable {
		t.Fatalf("expected NotApplicable when ip6tables absent, got state=%q err=%v", st, err)
	}
}
