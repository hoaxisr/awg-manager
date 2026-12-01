//go:build linux

package firc

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"os/exec"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

const (
	netnsEnvWorker        = "FIRC_NETNS_WORKER"
	cutoverNetnsEnvWorker = "FIRC_CUTOVER_NETNS_WORKER"
	netnsCloudIP1         = "192.0.2.10"
	netnsCloudIP2         = "192.0.2.20"
	netnsStaticCIDRIP     = "185.162.93.10"
	netnsStaticCIDR       = "185.162.93.0/24"
	netnsControlWANIP     = "203.0.113.10"
	netnsPort             = 19001
	netnsRedirPort        = 19443
	netnsForeignMark      = 0x00001234
	netnsTunBypassMark    = 0x00020000
	cutoverNetnsPort      = 19080
	cutoverFakeIP         = "198.18.0.10"
)

func TestKeenDNSOutputRoutingNetns(t *testing.T) {
	if os.Getenv(netnsEnvWorker) != "" || os.Getenv(cutoverNetnsEnvWorker) != "" {
		return
	}
	if os.Geteuid() != 0 {
		t.Skipf("requires root for Linux netns/iptables/ipset test (euid=%d)", os.Geteuid())
	}
	for _, bin := range []string{"ip", "iptables", "ipset"} {
		if _, err := exec.LookPath(bin); err != nil {
			t.Skipf("%s binary unavailable: %v", bin, err)
		}
	}

	suffix := fmt.Sprintf("%d", os.Getpid())
	nsRouter := "fext-rtr-" + suffix
	nsWAN := "fext-wan-" + suffix
	nsTun := "fext-tun-" + suffix

	mustRun := func(name string, args ...string) {
		t.Helper()
		out, err := exec.Command(name, args...).CombinedOutput()
		if err != nil {
			t.Fatalf("%s %s failed: %v\n%s", name, strings.Join(args, " "), err, string(out))
		}
	}
	nsRun := func(ns string, args ...string) {
		t.Helper()
		full := append([]string{"netns", "exec", ns}, args...)
		mustRun("ip", full...)
	}

	_ = exec.Command("ip", "netns", "del", nsRouter).Run()
	_ = exec.Command("ip", "netns", "del", nsWAN).Run()
	_ = exec.Command("ip", "netns", "del", nsTun).Run()

	mustRun("ip", "netns", "add", nsRouter)
	mustRun("ip", "netns", "add", nsWAN)
	mustRun("ip", "netns", "add", nsTun)
	t.Cleanup(func() {
		_ = exec.Command("ip", "netns", "del", nsRouter).Run()
		_ = exec.Command("ip", "netns", "del", nsWAN).Run()
		_ = exec.Command("ip", "netns", "del", nsTun).Run()
	})

	// Create router <-> WAN and router <-> Tun veth pairs.
	mustRun("ip", "link", "add", "vwan_r", "netns", nsRouter, "type", "veth", "peer", "name", "vwan_p", "netns", nsWAN)
	mustRun("ip", "link", "add", "vtun_r", "netns", nsRouter, "type", "veth", "peer", "name", "vtun_p", "netns", nsTun)

	// Configure router namespace.
	nsRun(nsRouter, "ip", "link", "set", "lo", "up")
	nsRun(nsRouter, "ip", "addr", "add", "10.201.0.1/24", "dev", "vwan_r")
	nsRun(nsRouter, "ip", "link", "set", "vwan_r", "up")
	nsRun(nsRouter, "ip", "addr", "add", "10.202.0.1/24", "dev", "vtun_r")
	nsRun(nsRouter, "ip", "link", "set", "vtun_r", "up")
	nsRun(nsRouter, "ip", "route", "replace", "default", "via", "10.201.0.2", "dev", "vwan_r")
	nsRun(nsRouter, "ip", "route", "replace", "default", "via", "10.202.0.2", "dev", "vtun_r", "table", "201")
	nsRun(nsRouter, "ip", "rule", "add", "pref", "100", "fwmark", "0x40010000/0x40ff0000", "lookup", "201")
	_ = exec.Command("ip", "netns", "exec", nsRouter, "sysctl", "-w",
		"net.ipv4.conf.all.rp_filter=0",
		"net.ipv4.conf.default.rp_filter=0",
		"net.ipv4.conf.vwan_r.rp_filter=0",
		"net.ipv4.conf.vtun_r.rp_filter=0",
		"net.ipv4.conf.all.route_localnet=1",
	).Run()

	// Configure WAN remote namespace.
	nsRun(nsWAN, "ip", "link", "set", "lo", "up")
	nsRun(nsWAN, "ip", "addr", "add", "10.201.0.2/24", "dev", "vwan_p")
	nsRun(nsWAN, "ip", "link", "set", "vwan_p", "up")
	for _, ip := range []string{netnsCloudIP1, netnsCloudIP2, netnsStaticCIDRIP, netnsControlWANIP} {
		nsRun(nsWAN, "ip", "addr", "add", ip+"/32", "dev", "lo")
	}
	nsRun(nsWAN, "ip", "route", "replace", "10.201.0.0/24", "dev", "vwan_p")
	nsRun(nsWAN, "ip", "route", "replace", "default", "via", "10.201.0.1", "dev", "vwan_p")
	_ = exec.Command("ip", "netns", "exec", nsWAN, "sysctl", "-w",
		"net.ipv4.conf.all.rp_filter=0",
		"net.ipv4.conf.default.rp_filter=0",
		"net.ipv4.conf.vwan_p.rp_filter=0",
	).Run()

	// Configure TUN remote namespace. Deliberately only routes 10.202.0.0/24 (not 10.201.0.0/24)
	// and drops non-redirected TCP to cloud IPs, so misclassified WAN connections break immediately.
	nsRun(nsTun, "ip", "link", "set", "lo", "up")
	nsRun(nsTun, "ip", "addr", "add", "10.202.0.2/24", "dev", "vtun_p")
	nsRun(nsTun, "ip", "link", "set", "vtun_p", "up")
	for _, ip := range []string{netnsCloudIP1, netnsCloudIP2, netnsStaticCIDRIP} {
		nsRun(nsTun, "ip", "addr", "add", ip+"/32", "dev", "lo")
	}
	nsRun(nsTun, "ip", "route", "replace", "10.202.0.0/24", "dev", "vtun_p")
	_ = exec.Command("ip", "netns", "exec", nsTun, "sysctl", "-w",
		"net.ipv4.conf.all.rp_filter=0",
		"net.ipv4.conf.default.rp_filter=0",
		"net.ipv4.conf.vtun_p.rp_filter=0",
	).Run()

	exe, err := os.Executable()
	if err != nil {
		t.Fatalf("os.Executable: %v", err)
	}

	startPeer := func(ns, role string) {
		t.Helper()
		cmd := exec.Command("ip", "netns", "exec", ns, exe, "-test.run=^TestKeenDNSOutputRoutingNetnsWorker$", "-test.v")
		cmd.Env = append(os.Environ(), netnsEnvWorker+"="+role)
		stdout, err := cmd.StdoutPipe()
		if err != nil {
			t.Fatalf("StdoutPipe(%s): %v", role, err)
		}
		var stderrBuf strings.Builder
		cmd.Stderr = &stderrBuf
		if err := cmd.Start(); err != nil {
			t.Fatalf("start %s worker: %v", role, err)
		}
		t.Cleanup(func() {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
		})

		ready := make(chan error, 1)
		go func() {
			sc := bufio.NewScanner(stdout)
			for sc.Scan() {
				if strings.TrimSpace(sc.Text()) == "READY "+role {
					ready <- nil
					// Drain remaining output.
					_, _ = io.Copy(io.Discard, stdout)
					return
				}
			}
			ready <- fmt.Errorf("%s worker exited before READY; stderr=%s", role, stderrBuf.String())
		}()
		select {
		case err := <-ready:
			if err != nil {
				t.Fatal(err)
			}
		case <-time.After(10 * time.Second):
			t.Fatalf("timed out waiting for %s worker READY; stderr=%s", role, stderrBuf.String())
		}
	}

	startPeer(nsWAN, "wan")
	startPeer(nsTun, "tun")

	routerCmd := exec.Command("ip", "netns", "exec", nsRouter, exe, "-test.run=^TestKeenDNSOutputRoutingNetnsWorker$", "-test.v")
	routerCmd.Env = append(os.Environ(), netnsEnvWorker+"=router")
	out, err := routerCmd.CombinedOutput()
	if err != nil {
		t.Fatalf("netns router worker failed: %v\n%s", err, string(out))
	}
	t.Logf("netns router worker output:\n%s", string(out))
}

func TestKeenDNSOutputRoutingNetnsWorker(t *testing.T) {
	role := os.Getenv(netnsEnvWorker)
	if role == "" {
		t.Skip("worker-only helper invoked by TestKeenDNSOutputRoutingNetns")
	}

	switch role {
	case "wan":
		runNetnsRemoteWorker(t, "wan", "WAN", true, []string{netnsCloudIP1, netnsCloudIP2, netnsStaticCIDRIP, netnsControlWANIP})
	case "tun":
		runNetnsRemoteWorker(t, "tun", "TUN", false, []string{netnsCloudIP1, netnsCloudIP2, netnsStaticCIDRIP})
	case "router":
		runNetnsRouterWorker(t)
	default:
		t.Fatalf("unknown %s=%q", netnsEnvWorker, role)
	}
}

func runNetnsRemoteWorker(t *testing.T, role, tag string, acceptTCP bool, udpIPs []string) {
	t.Helper()
	var listeners []io.Closer
	defer func() {
		for _, c := range listeners {
			_ = c.Close()
		}
	}()

	if acceptTCP {
		ln, err := net.Listen("tcp4", fmt.Sprintf("0.0.0.0:%d", netnsPort))
		if err != nil {
			t.Fatalf("%s listen tcp: %v", role, err)
		}
		listeners = append(listeners, ln)
		go func() {
			for {
				conn, err := ln.Accept()
				if err != nil {
					return
				}
				go serveTaggedEchoTCP(conn, tag)
			}
		}()
	}

	// Bind per-IP UDP listeners so replies originate from the exact queried destination IP
	// instead of falling back to the primary veth address (10.201.0.2 / 10.202.0.2).
	for _, ip := range udpIPs {
		udpConn, err := net.ListenPacket("udp4", fmt.Sprintf("%s:%d", ip, netnsPort))
		if err != nil {
			t.Fatalf("%s listen udp %s: %v", role, ip, err)
		}
		listeners = append(listeners, udpConn)
		go func(c net.PacketConn) {
			buf := make([]byte, 2048)
			for {
				n, addr, err := c.ReadFrom(buf)
				if err != nil {
					return
				}
				_, _ = c.WriteTo([]byte(tag+":"+string(buf[:n])), addr)
			}
		}(udpConn)
	}

	fmt.Printf("READY %s\n", role)
	// Wait until killed by parent Cleanup.
	select {}
}

func serveTaggedEchoTCP(conn net.Conn, tag string) {
	defer conn.Close()
	sc := bufio.NewScanner(conn)
	for sc.Scan() {
		_, err := fmt.Fprintf(conn, "%s:%s\n", tag, sc.Text())
		if err != nil {
			return
		}
	}
}

func runNetnsRouterWorker(t *testing.T) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()

	// Start local FIRC TCP redirect listener (target of FIRC_REDIR).
	redirLn, err := net.Listen("tcp4", fmt.Sprintf("0.0.0.0:%d", netnsRedirPort))
	if err != nil {
		t.Fatalf("listen redir proxy: %v", err)
	}
	defer redirLn.Close()
	go func() {
		for {
			c, err := redirLn.Accept()
			if err != nil {
				return
			}
			go serveTaggedEchoTCP(c, "PROXY")
		}
	}()

	mustIpt := func(args ...string) {
		t.Helper()
		out, err := exec.Command("iptables", append([]string{"-w"}, args...)...).CombinedOutput()
		if err != nil {
			t.Fatalf("iptables %s: %v\n%s", strings.Join(args, " "), err, string(out))
		}
	}

	// Simulate simulated upstream fircd chains + foreign service chains & ipsets.
	mustIpt("-t", "mangle", "-N", "FOREIGN_OUT")
	mustIpt("-t", "mangle", "-A", "FOREIGN_OUT", "-j", "RETURN")
	mustIpt("-t", "mangle", "-A", "OUTPUT", "-j", "FOREIGN_OUT")
	mustIpt("-t", "mangle", "-N", "FOREIGN_POST")
	// Match specific 0x40011234 before masked 0x40010000/0x40ff0000 so ACCEPT on the first does not shadow the second.
	mustIpt("-t", "mangle", "-A", "FOREIGN_POST", "-o", "vtun_r", "-m", "mark", "--mark", "0x40011234/0xffffffff", "-j", "ACCEPT")
	mustIpt("-t", "mangle", "-A", "FOREIGN_POST", "-o", "vtun_r", "-m", "mark", "--mark", "0x40010000/0x40ff0000", "-j", "ACCEPT")
	mustIpt("-t", "mangle", "-A", "FOREIGN_POST", "-o", "vwan_r", "-m", "mark", "--mark", "0x00001234/0xffffffff", "-j", "ACCEPT")
	mustIpt("-t", "mangle", "-A", "POSTROUTING", "-j", "FOREIGN_POST")
	// Real tunnel interfaces SNAT locally-originated traffic after OUTPUT mark rerouting;
	// otherwise connected sockets bound to vwan_r (10.201.0.1) reach nsTun with an unroutable source IP.
	mustIpt("-t", "nat", "-A", "POSTROUTING", "-o", "vtun_r", "-j", "SNAT", "--to-source", "10.202.0.1")
	mustIpt("-t", "filter", "-N", "FOREIGN_FLT")
	mustIpt("-t", "filter", "-A", "FOREIGN_FLT", "-j", "RETURN")
	mustIpt("-t", "filter", "-A", "OUTPUT", "-j", "FOREIGN_FLT")
	if out, err := exec.Command("ipset", "create", "FOREIGN_SET", "hash:net", "family", "inet", "-exist").CombinedOutput(); err != nil {
		t.Fatalf("ipset FOREIGN_SET: %v\n%s", err, string(out))
	}
	if out, err := exec.Command("ipset", "add", "FOREIGN_SET", "198.51.100.99", "-exist").CombinedOutput(); err != nil {
		t.Fatalf("ipset add FOREIGN_SET: %v\n%s", err, string(out))
	}

	// Build real fircd source chains in mangle and nat tables.
	if out, err := exec.Command("ipset", "create", "firc_c100d001", "hash:net", "family", "inet", "-exist").CombinedOutput(); err != nil {
		t.Fatalf("ipset create firc_c100d001: %v\n%s", err, string(out))
	}
	mustIpt("-t", "mangle", "-N", "FIRC_c100d001")
	mustIpt("-t", "mangle", "-N", "FIRC_c100d001D")
	mustIpt("-t", "mangle", "-A", "FIRC_c100d001D", "-j", "MARK", "--set-xmark", "0x40010000/0x40ff0000")
	mustIpt("-t", "mangle", "-A", "FIRC_c100d001", "-m", "set", "--match-set", "firc_c100d001", "dst", "-j", "FIRC_c100d001D")
	mustIpt("-t", "mangle", "-A", "FIRC_c100d001", "-d", netnsStaticCIDR, "-j", "FIRC_c100d001D")

	mustIpt("-t", "nat", "-N", "FIRC_REDIR")
	mustIpt("-t", "nat", "-A", "FIRC_REDIR", "-p", "tcp", "-j", "REDIRECT", "--to-ports", strconv.Itoa(netnsRedirPort))

	foreignBeforeMangleOut, _ := exec.Command("iptables", "-w", "-t", "mangle", "-S", "FOREIGN_OUT").Output()
	foreignBeforeFilterFlt, _ := exec.Command("iptables", "-w", "-t", "filter", "-S", "FOREIGN_FLT").Output()
	foreignBeforeIpset, _ := exec.Command("ipset", "list", "FOREIGN_SET").Output()

	// Use REAL iptables / ipset / DNS / KeenCloud runners inside this namespace!
	// Pass the default runners explicitly so hasCustomExt* returns true even when
	// ConfigDir is t.TempDir() (not /opt/etc/firc).
	SetExtIptablesRunner(defaultExtIptablesRunner)
	SetExtIpsetRunner(defaultExtIpsetRunner)
	InvalidateOutputRoutingCache()
	t.Cleanup(func() {
		SetExtIptablesRunner(nil)
		SetExtIpsetRunner(nil)
		InvalidateOutputRoutingCache()
		SetExtDNSLookupIPv4(nil)
	})

	var cloudIPMu sync.Mutex
	activeCloudIP := netnsCloudIP1
	SetExtDNSLookupIPv4(func(_ context.Context, _ string) ([]netip.Addr, error) {
		cloudIPMu.Lock()
		ip := activeCloudIP
		cloudIPMu.Unlock()
		return []netip.Addr{netip.MustParseAddr(ip)}, nil
	})

	op := NewOperator(Options{ConfigDir: t.TempDir(), InboundPort: 1099})
	op.SetKeenCloudProvider(func(_ context.Context) (KeenCloudRelaySnapshot, error) {
		cloudIPMu.Lock()
		ip := activeCloudIP
		cloudIPMu.Unlock()
		return KeenCloudRelaySnapshot{Enabled: true, RelayIPs: []string{ip}}, nil
	})

	var groupsMu sync.Mutex
	groups := []Group{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Method == http.MethodGet && (r.URL.Path == "/api/v1/system" || r.URL.Path == "/api/v1/system/netfilter"):
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{"dirty":false}`))
		case r.Method == http.MethodPost && r.URL.Path == "/api/v1/reload":
			_, _ = w.Write([]byte(`{"dirty":false}`))
		case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/api/v1/groups"):
			groupsMu.Lock()
			snap := cloneGroups(groups)
			groupsMu.Unlock()
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": snap})
		case r.Method == http.MethodPut && r.URL.Path == "/api/v1/groups":
			var req struct {
				Groups []Group `json:"groups"`
			}
			_ = json.NewDecoder(r.Body).Decode(&req)
			groupsMu.Lock()
			groups = cloneGroups(req.Groups)
			groupsMu.Unlock()
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": req.Groups})
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer srv.Close()
	op.SetClient(NewHTTPClient(srv.URL, srv.Client()))

	dialTCPWithMark := func(ip string, soMark int) (net.Conn, error) {
		d := net.Dialer{
			Timeout: 3 * time.Second,
			Control: func(_, _ string, c syscall.RawConn) error {
				if soMark == 0 {
					return nil
				}
				var sockErr error
				if err := c.Control(func(fd uintptr) {
					sockErr = syscall.SetsockoptInt(int(fd), syscall.SOL_SOCKET, syscall.SO_MARK, soMark)
				}); err != nil {
					return err
				}
				return sockErr
			},
		}
		return d.DialContext(ctx, "tcp4", fmt.Sprintf("%s:%d", ip, netnsPort))
	}

	roundTripTCP := func(c net.Conn, msg string) string {
		t.Helper()
		_ = c.SetDeadline(time.Now().Add(3 * time.Second))
		if _, err := fmt.Fprintf(c, "%s\n", msg); err != nil {
			t.Fatalf("TCP write %q: %v", msg, err)
		}
		line, err := bufio.NewReader(c).ReadString('\n')
		if err != nil {
			t.Fatalf("TCP read for %q: %v", msg, err)
		}
		return strings.TrimSpace(line)
	}

	dialUDPWithMark := func(ip string, soMark int) *net.UDPConn {
		t.Helper()
		d := net.Dialer{
			Timeout: 3 * time.Second,
			Control: func(_, _ string, c syscall.RawConn) error {
				if soMark == 0 {
					return nil
				}
				var sockErr error
				if err := c.Control(func(fd uintptr) {
					sockErr = syscall.SetsockoptInt(int(fd), syscall.SOL_SOCKET, syscall.SO_MARK, soMark)
				}); err != nil {
					return err
				}
				return sockErr
			},
		}
		conn, err := d.DialContext(ctx, "udp4", fmt.Sprintf("%s:%d", ip, netnsPort))
		if err != nil {
			t.Fatalf("dial UDP %s (mark=0x%x): %v", ip, soMark, err)
		}
		return conn.(*net.UDPConn)
	}

	roundTripUDP := func(c *net.UDPConn, msg string) string {
		t.Helper()
		_ = c.SetDeadline(time.Now().Add(3 * time.Second))
		if _, err := c.Write([]byte(msg)); err != nil {
			t.Fatalf("UDP write %q: %v", msg, err)
		}
		buf := make([]byte, 512)
		n, err := c.Read(buf)
		if err != nil {
			t.Fatalf("UDP read for %q: %v", msg, err)
		}
		return string(buf[:n])
	}

	// 1. Open long-lived non-FIRC TCP connections BEFORE enabling KeenDNS:
	//    - dynamic ipset target (netnsCloudIP1) with plain mark=0 and foreign SO_MARK=0x1234
	//    - static cloud CIDR target (netnsStaticCIDRIP)
	//    - unrelated WAN control target
	preIpsetConn, err := dialTCPWithMark(netnsCloudIP1, 0)
	if err != nil {
		t.Fatalf("pre-enable dial cloudIP1: %v", err)
	}
	defer preIpsetConn.Close()
	if got := roundTripTCP(preIpsetConn, "before_ipset"); got != "WAN:before_ipset" {
		t.Fatalf("preIpsetConn before enable got %q, want WAN:before_ipset", got)
	}

	preForeignConn, err := dialTCPWithMark(netnsCloudIP1, netnsForeignMark)
	if err != nil {
		t.Fatalf("pre-enable dial foreign mark: %v", err)
	}
	defer preForeignConn.Close()
	if got := roundTripTCP(preForeignConn, "before_foreign"); got != "WAN:before_foreign" {
		t.Fatalf("preForeignConn before enable got %q, want WAN:before_foreign", got)
	}

	preStaticConn, err := dialTCPWithMark(netnsStaticCIDRIP, 0)
	if err != nil {
		t.Fatalf("pre-enable dial static CIDR: %v", err)
	}
	defer preStaticConn.Close()
	if got := roundTripTCP(preStaticConn, "before_static"); got != "WAN:before_static" {
		t.Fatalf("preStaticConn before enable got %q, want WAN:before_static", got)
	}

	preControlConn, err := dialTCPWithMark(netnsControlWANIP, 0)
	if err != nil {
		t.Fatalf("pre-enable dial control WAN: %v", err)
	}
	defer preControlConn.Close()
	if got := roundTripTCP(preControlConn, "before_ctrl"); got != "WAN:before_ctrl" {
		t.Fatalf("preControlConn before enable got %q, want WAN:before_ctrl", got)
	}

	// 2. Enable KeenDNS Cloud with XHTTP DISABLED (needXHTTP == false).
	cfgKDOnXhttpOff := ExtConfig{
		KeenDNSCloud: KeenDNSCloudConfig{Enabled: true, Interfaces: []string{"tunvless0"}},
	}
	if _, err := op.ApplyExtConfig(ctx, cfgKDOnXhttpOff); err != nil {
		t.Fatalf("ApplyExtConfig(KD=on,XHTTP=off): %v", err)
	}

	// Inspect real iptables -S canonicalization inside netns to guarantee reconcile idempotency.
	if err := op.ReconcileExtNetfilterStrict(ctx, cfgKDOnXhttpOff, []Group{{ID: KeenDNSGroupID, Name: "KeenDNS", Interface: []string{"tunvless0"}, Enable: true}}); err != nil {
		t.Fatalf("idempotent ReconcileExtNetfilterStrict failed (possible iptables -S canonical mismatch): %v", err)
	}

	// Pre-existing ESTABLISHED connections MUST stay on direct WAN!
	for _, tc := range []struct {
		name string
		c    net.Conn
		msg  string
		want string
	}{
		{"pre-ipset-TCP", preIpsetConn, "after_ipset", "WAN:after_ipset"},
		{"pre-foreign-mark-TCP", preForeignConn, "after_foreign", "WAN:after_foreign"},
		{"pre-static-CIDR-TCP", preStaticConn, "after_static", "WAN:after_static"},
		{"pre-control-WAN-TCP", preControlConn, "after_ctrl", "WAN:after_ctrl"},
	} {
		if got := roundTripTCP(tc.c, tc.msg); got != tc.want {
			t.Fatalf("%s disrupted after enabling KeenDNS: got %q want %q", tc.name, got, tc.want)
		}
	}

	// New TCP connections to dynamic FEXT_CLOUD IP and static cloud CIDR MUST enter proxy and stay proxied on subsequent packets.
	newIpsetTCP, err := dialTCPWithMark(netnsCloudIP1, 0)
	if err != nil {
		t.Fatalf("new ipset TCP dial failed: %v", err)
	}
	defer newIpsetTCP.Close()
	for _, msg := range []string{"pkt1", "pkt2", "pkt3"} {
		if got := roundTripTCP(newIpsetTCP, msg); got != "PROXY:"+msg {
			t.Fatalf("new ipset TCP (%s): got %q want PROXY:%s", msg, got, msg)
		}
	}

	newStaticTCP, err := dialTCPWithMark(netnsStaticCIDRIP, 0)
	if err != nil {
		t.Fatalf("new static CIDR TCP dial failed: %v", err)
	}
	defer newStaticTCP.Close()
	for _, msg := range []string{"spkt1", "spkt2"} {
		if got := roundTripTCP(newStaticTCP, msg); got != "PROXY:"+msg {
			t.Fatalf("new static CIDR TCP (%s): got %q want PROXY:%s", msg, got, msg)
		}
	}

	// New UDP flows with XHTTP OFF MUST restore 0x40010000 on packet 2+ so every packet goes via vtun_r ("TUN:...").
	// Test both dynamic ipset and static CIDR, AND foreign SO_MARK=0x1234 preservation.
	newIpsetUDP := dialUDPWithMark(netnsCloudIP1, 0)
	defer newIpsetUDP.Close()
	for _, msg := range []string{"u1", "u2", "u3"} {
		if got := roundTripUDP(newIpsetUDP, msg); got != "TUN:"+msg {
			t.Fatalf("new ipset UDP packet %q with XHTTP=off got %q, want TUN:%s", msg, got, msg)
		}
	}

	newStaticForeignUDP := dialUDPWithMark(netnsStaticCIDRIP, netnsForeignMark)
	defer newStaticForeignUDP.Close()
	for _, msg := range []string{"sfu1", "sfu2"} {
		if got := roundTripUDP(newStaticForeignUDP, msg); got != "TUN:"+msg {
			t.Fatalf("new static CIDR UDP with foreign SO_MARK=0x%x packet %q got %q, want TUN:%s",
				netnsForeignMark, msg, got, msg)
		}
	}

	// Verify kernel counters proved exact mark preservation:
	// - vtun_r saw packets with 0x40011234/0xffffffff (foreign 0x1234 preserved + FIRC 0x40010000 restored)
	// - vwan_r saw preForeignConn packets with 0x00001234/0xffffffff (FIRC bits remained 0)
	postCounters, _ := exec.Command("iptables", "-w", "-t", "mangle", "-L", "FOREIGN_POST", "-v", "-n", "-x").CombinedOutput()
	postText := string(postCounters)
	for _, wantMark := range []string{"0x40011234", "0x1234", "0x40010000"} {
		if !strings.Contains(postText, wantMark) {
			t.Fatalf("FOREIGN_POST missing expected mark line %s:\n%s", wantMark, postText)
		}
	}
	if countLine := extractMarkPacketCount(postText, "0x40011234"); countLine < 2 {
		t.Fatalf("expected >=2 packets on vtun_r with exact preserved+restored mark 0x40011234, got %d\n%s", countLine, postText)
	}
	if countLine := extractMarkPacketCount(postText, "0x1234"); countLine < 1 {
		t.Fatalf("expected >=1 packets on vwan_r with untouched foreign mark 0x1234, got %d\n%s", countLine, postText)
	}

	// Verify tunnel uplink bypass mark (0x00020000, inside 0x00ff0000) is NOT hijacked into FEXT_c100d001 / REDIR.
	bypassTCP, err := dialTCPWithMark(netnsCloudIP1, netnsTunBypassMark)
	if err != nil {
		t.Fatalf("tunnel bypass dial failed: %v", err)
	}
	defer bypassTCP.Close()
	if got := roundTripTCP(bypassTCP, "bypass"); got != "WAN:bypass" {
		t.Fatalf("tunnel uplink bypass mark 0x%x was hijacked: got %q want WAN:bypass", netnsTunBypassMark, got)
	}

	// 3. Test dynamic FEXT_CLOUD swap:
	//    Open a direct connection to netnsCloudIP2 while it is NOT in FEXT_CLOUD yet.
	preSwapConn2, err := dialTCPWithMark(netnsCloudIP2, 0)
	if err != nil {
		t.Fatalf("pre-swap dial cloudIP2: %v", err)
	}
	defer preSwapConn2.Close()
	if got := roundTripTCP(preSwapConn2, "preswap2"); got != "WAN:preswap2" {
		t.Fatalf("preSwapConn2 before swap got %q, want WAN:preswap2", got)
	}

	cloudIPMu.Lock()
	activeCloudIP = netnsCloudIP2
	cloudIPMu.Unlock()
	if err := op.syncKeenDNSCloudWithGen(ctx, true, 0, true); err != nil {
		t.Fatalf("syncKeenDNSCloudWithGen swap to cloudIP2 failed: %v", err)
	}
	// Existing ESTABLISHED connection to cloudIP2 MUST survive swap on WAN; already-active FIRC UDP to cloudIP1 MUST stay on TUN via connmark!
	if got := roundTripTCP(preSwapConn2, "afterswap2"); got != "WAN:afterswap2" {
		t.Fatalf("preSwapConn2 broke after FEXT_CLOUD swap: got %q want WAN:afterswap2", got)
	}
	if got := roundTripUDP(newIpsetUDP, "afterswap_existing_firc"); got != "TUN:afterswap_existing_firc" {
		t.Fatalf("already-classified FIRC flow to cloudIP1 lost route after swap: got %q want TUN:...", got)
	}
	newIP2TCP, err := dialTCPWithMark(netnsCloudIP2, 0)
	if err != nil {
		t.Fatalf("new cloudIP2 TCP dial after swap: %v", err)
	}
	defer newIP2TCP.Close()
	if got := roundTripTCP(newIP2TCP, "ip2_proxy"); got != "PROXY:ip2_proxy" {
		t.Fatalf("new connection to swapped cloudIP2 got %q, want PROXY:ip2_proxy", got)
	}

	// 4. Disable KeenDNS -> cleanup, existing WAN connections survive, new cloud connections return to WAN, foreign rules untouched.
	cfgKDOff := ExtConfig{
		KeenDNSCloud: KeenDNSCloudConfig{Enabled: false, Interfaces: []string{"tunvless0"}},
	}
	if _, err := op.ApplyExtConfig(ctx, cfgKDOff); err != nil {
		t.Fatalf("ApplyExtConfig(KD=off) failed: %v", err)
	}
	if got := roundTripTCP(preIpsetConn, "during_disable"); got != "WAN:during_disable" {
		t.Fatalf("preIpsetConn failed during disable: %q", got)
	}
	duringDisableNew, err := dialTCPWithMark(netnsCloudIP2, 0)
	if err != nil {
		t.Fatalf("dial cloudIP2 while disabled failed: %v", err)
	}
	defer duringDisableNew.Close()
	if got := roundTripTCP(duringDisableNew, "wan_disabled"); got != "WAN:wan_disabled" {
		t.Fatalf("expected direct WAN while KeenDNS disabled, got %q", got)
	}

	// 5. Re-enable KeenDNS while duringDisableNew stays ESTABLISHED!
	if _, err := op.ApplyExtConfig(ctx, cfgKDOnXhttpOff); err != nil {
		t.Fatalf("ApplyExtConfig re-enable failed: %v", err)
	}
	if got := roundTripTCP(duringDisableNew, "survived_reenable"); got != "WAN:survived_reenable" {
		t.Fatalf("pre-existing connection opened during disable broke on re-enable: got %q", got)
	}
	reenabledNew, err := dialTCPWithMark(netnsCloudIP2, 0)
	if err != nil {
		t.Fatalf("new dial after re-enable failed: %v", err)
	}
	defer reenabledNew.Close()
	if got := roundTripTCP(reenabledNew, "reenabled_proxy"); got != "PROXY:reenabled_proxy" {
		t.Fatalf("new connection after re-enable got %q, want PROXY:reenabled_proxy", got)
	}

	// 6. Disable again and assert foreign iptables chains & foreign ipsets had zero unwanted changes.
	if _, err := op.ApplyExtConfig(ctx, cfgKDOff); err != nil {
		t.Fatalf("final disable failed: %v", err)
	}
	foreignAfterMangleOut, _ := exec.Command("iptables", "-w", "-t", "mangle", "-S", "FOREIGN_OUT").Output()
	foreignAfterFilterFlt, _ := exec.Command("iptables", "-w", "-t", "filter", "-S", "FOREIGN_FLT").Output()
	foreignAfterIpset, _ := exec.Command("ipset", "list", "FOREIGN_SET").Output()
	if string(foreignBeforeMangleOut) != string(foreignAfterMangleOut) {
		t.Fatalf("foreign mangle chain altered:\nbefore:\n%s\nafter:\n%s", foreignBeforeMangleOut, foreignAfterMangleOut)
	}
	if string(foreignBeforeFilterFlt) != string(foreignAfterFilterFlt) {
		t.Fatalf("foreign filter chain altered:\nbefore:\n%s\nafter:\n%s", foreignBeforeFilterFlt, foreignAfterFilterFlt)
	}
	if string(foreignBeforeIpset) != string(foreignAfterIpset) {
		t.Fatalf("foreign ipset altered:\nbefore:\n%s\nafter:\n%s", foreignBeforeIpset, foreignAfterIpset)
	}
}

func extractMarkPacketCount(iptablesLOutput, markHex string) uint64 {
	for _, line := range strings.Split(iptablesLOutput, "\n") {
		fields := strings.Fields(line)
		if len(fields) == 0 {
			continue
		}
		matchedMark := false
		for _, f := range fields {
			if f == markHex || f == markHex+"/0xffffffff" {
				matchedMark = true
				break
			}
		}
		if matchedMark {
			if n, err := strconv.ParseUint(fields[0], 10, 64); err == nil {
				return n
			}
		}
	}
	return 0
}

type cutoverProbeReport struct {
	Total100    int    `json:"total100"`
	Tun100      int    `json:"tun100"`
	Wan100      int    `json:"wan100"`
	Refused100  int    `json:"refused100"`
	TotalFake   int    `json:"totalFake"`
	TunFake     int    `json:"tunFake"`
	WanFake     int    `json:"wanFake"`
	RefusedFake int    `json:"refusedFake"`
	FirstLeak   string `json:"firstLeak,omitempty"`
}

func runCutoverTaggedTCPSink(t *testing.T, role, tag, stopFile string) {
	t.Helper()
	ln, err := net.Listen("tcp4", fmt.Sprintf("0.0.0.0:%d", cutoverNetnsPort))
	if err != nil {
		t.Fatalf("%s listen tcp: %v", role, err)
	}
	defer ln.Close()

	go func() {
		for {
			if _, err := os.Stat(stopFile); err == nil {
				_ = ln.Close()
				return
			}
			time.Sleep(20 * time.Millisecond)
		}
	}()

	fmt.Printf("READY %s\n", role)
	for {
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		go func(c net.Conn) {
			defer c.Close()
			_ = c.SetWriteDeadline(time.Now().Add(time.Second))
			_, _ = fmt.Fprintf(c, "%s\n", tag)
		}(conn)
	}
}

func probeCutoverAddr(addr string, timeout time.Duration) (string, error) {
	conn, err := net.DialTimeout("tcp4", addr, timeout)
	if err != nil {
		return "", err
	}
	defer conn.Close()
	_ = conn.SetReadDeadline(time.Now().Add(timeout))
	line, err := bufio.NewReader(conn).ReadString('\n')
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(line), nil
}

func runCutoverProbeOnce(t *testing.T, addr string) {
	t.Helper()
	tag, err := probeCutoverAddr(addr, 1500*time.Millisecond)
	if err != nil {
		fmt.Printf("ERR:%v\n", err)
		t.Fatalf("probe-once %s failed: %v", addr, err)
	}
	fmt.Printf("TAG:%s\n", tag)
}

func runCutoverContinuousProber(t *testing.T, startFile, stopFile, reportFile string) {
	t.Helper()
	fmt.Println("READY prober")
	for {
		if _, err := os.Stat(startFile); err == nil {
			break
		}
		if _, err := os.Stat(stopFile); err == nil {
			break
		}
		time.Sleep(5 * time.Millisecond)
	}

	var mu sync.Mutex
	var rep cutoverProbeReport
	var wg sync.WaitGroup

	probeLoop := func(addr string, isFake bool) {
		defer wg.Done()
		for {
			if _, err := os.Stat(stopFile); err == nil {
				return
			}
			tag, err := probeCutoverAddr(addr, 60*time.Millisecond)
			mu.Lock()
			if isFake {
				rep.TotalFake++
			} else {
				rep.Total100++
			}
			if err == nil {
				if tag == "TUN" {
					if isFake {
						rep.TunFake++
					} else {
						rep.Tun100++
					}
				} else if strings.HasPrefix(tag, "WAN") {
					if isFake {
						rep.WanFake++
					} else {
						rep.Wan100++
					}
					if rep.FirstLeak == "" {
						rep.FirstLeak = fmt.Sprintf("addr=%s got=%q", addr, tag)
					}
				}
			} else if strings.Contains(strings.ToLower(err.Error()), "connection refused") {
				if isFake {
					rep.RefusedFake++
				} else {
					rep.Refused100++
				}
			}
			mu.Unlock()
			time.Sleep(10 * time.Millisecond)
		}
	}

	wg.Add(2)
	go probeLoop(fmt.Sprintf("%s:%d", netnsCloudIP1, cutoverNetnsPort), false)
	go probeLoop(fmt.Sprintf("%s:%d", cutoverFakeIP, cutoverNetnsPort), true)
	wg.Wait()

	data, _ := json.MarshalIndent(rep, "", "  ")
	if err := os.WriteFile(reportFile, data, 0644); err != nil {
		t.Fatalf("write prober report: %v", err)
	}
}

func extractDstPacketCount(iptablesLOutput, dstIP string) uint64 {
	for _, line := range strings.Split(iptablesLOutput, "\n") {
		fields := strings.Fields(line)
		if len(fields) < 9 {
			continue
		}
		matched := false
		for _, f := range fields {
			if f == dstIP || f == dstIP+"/32" {
				matched = true
				break
			}
		}
		if matched {
			if n, err := strconv.ParseUint(fields[0], 10, 64); err == nil {
				return n
			}
		}
	}
	return 0
}
