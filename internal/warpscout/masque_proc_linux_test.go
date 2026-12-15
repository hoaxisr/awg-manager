//go:build linux

package warpscout

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestSetMasqueCmdAttr_SetsPdeathsigAndPgid(t *testing.T) {
	cmd := exec.Command("/opt/sbin/usque", "nativetun")
	setMasqueCmdAttr(cmd)
	if cmd.SysProcAttr == nil {
		t.Fatal("expected SysProcAttr to be set")
	}
	if !cmd.SysProcAttr.Setpgid {
		t.Fatal("expected Setpgid=true")
	}
	if cmd.SysProcAttr.Pdeathsig != syscall.SIGTERM {
		t.Fatalf("expected Pdeathsig=SIGTERM, got %v", cmd.SysProcAttr.Pdeathsig)
	}
}

func TestUsqueCmdlineMatches(t *testing.T) {
	cases := []struct {
		name       string
		args       []string
		iface      string
		cfgPath    string
		runtimeDir string
		want       bool
	}{
		{
			name:  "matches interface name flag",
			args:  []string{"/opt/sbin/usque", "-c", "/opt/etc/awg-manager/run/usque/masque-1.json", "nativetun", "--interface-name", "opkgtun10"},
			iface: "opkgtun10",
			want:  true,
		},
		{
			name:    "matches both interface and config path",
			args:    []string{"/opt/sbin/usque", "-c", "/opt/etc/awg-manager/run/usque/masque-1.json", "nativetun", "--interface-name", "opkgtun10"},
			iface:   "opkgtun10",
			cfgPath: "/opt/etc/awg-manager/run/usque/masque-1.json",
			want:    true,
		},
		{
			name:    "ignores foreign usque with same interface but different config path",
			args:    []string{"/opt/sbin/usque", "-c", "/opt/etc/my-manual-usque.json", "nativetun", "--interface-name", "opkgtun10"},
			iface:   "opkgtun10",
			cfgPath: "/opt/etc/awg-manager/run/usque/masque-1.json",
			want:    false,
		},
		{
			name:    "matches config path flag alone",
			args:    []string{"/opt/sbin/usque", "-c=/opt/etc/awg-manager/run/usque/masque-1.json", "nativetun", "--interface-name=opkgtun99"},
			cfgPath: "/opt/etc/awg-manager/run/usque/masque-1.json",
			want:    true,
		},
		{
			name:       "matches runtime dir for cleanup",
			args:       []string{"/opt/sbin/usque", "-c", "/opt/etc/awg-manager/run/usque/masque-2.json", "nativetun", "--interface-name", "opkgtun11"},
			runtimeDir: "/opt/etc/awg-manager/run/usque",
			want:       true,
		},
		{
			name:  "ignores socks probe mode",
			args:  []string{"/opt/sbin/usque", "-c", "/tmp/probe.json", "socks", "-b", "127.0.0.1", "-p", "1080"},
			iface: "opkgtun10",
			want:  false,
		},
		{
			name:  "ignores unrelated binary",
			args:  []string{"/opt/bin/sing-box", "nativetun", "--interface-name", "opkgtun10"},
			iface: "opkgtun10",
			want:  false,
		},
		{
			name:  "ignores different interface",
			args:  []string{"/opt/sbin/usque", "-c", "/opt/etc/awg-manager/run/usque/masque-1.json", "nativetun", "--interface-name", "opkgtun10"},
			iface: "opkgtun11",
			want:  false,
		},
		{
			name:       "ignores sibling dir with same prefix",
			args:       []string{"/opt/sbin/usque", "-c", "/opt/etc/awg-manager/run/usque-other/a.json", "nativetun", "--interface-name", "opkgtun10"},
			runtimeDir: "/opt/etc/awg-manager/run/usque",
			want:       false,
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := usqueCmdlineMatches(tc.args, tc.iface, tc.cfgPath, tc.runtimeDir); got != tc.want {
				t.Fatalf("usqueCmdlineMatches = %v, want %v", got, tc.want)
			}
		})
	}
}

func makeFakeTunProc(t *testing.T, procRoot string, pid, fd int, comm string, fdinfo *string) {
	t.Helper()
	pidDir := filepath.Join(procRoot, strconv.Itoa(pid))
	fdDir := filepath.Join(pidDir, "fd")
	fdinfoDir := filepath.Join(pidDir, "fdinfo")
	if err := os.MkdirAll(fdDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(fdinfoDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(pidDir, "comm"), []byte(comm+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("/dev/net/tun", filepath.Join(fdDir, strconv.Itoa(fd))); err != nil {
		t.Fatal(err)
	}
	if fdinfo != nil {
		if err := os.WriteFile(filepath.Join(fdinfoDir, strconv.Itoa(fd)), []byte(*fdinfo), 0o600); err != nil {
			t.Fatal(err)
		}
	}
}

func TestProcOwnsTunIfaceAt(t *testing.T) {
	procRoot := t.TempDir()

	// 1. /dev/net/tun open, no iff: line yet (pre-TUNSETIFF) -> NOT owned.
	preBind := "pos:\t0\nflags:\t02004002\n"
	makeFakeTunProc(t, procRoot, 1001, 5, "usque", &preBind)
	if owned, supported := procOwnsTunIfaceAt(procRoot, 1001, "opkgtun10"); !supported || owned {
		t.Fatalf("pre-TUNSETIFF must not report owned: owned=%v supported=%v", owned, supported)
	}

	// 2. /dev/net/tun bound to opkgtun10: exact match succeeds, prefix "opkgtun1" fails.
	bound := "pos:\t0\nflags:\t02004002\niff:\topkgtun10\n"
	makeFakeTunProc(t, procRoot, 1002, 7, "usque", &bound)
	if owned, supported := procOwnsTunIfaceAt(procRoot, 1002, "opkgtun10"); !supported || !owned {
		t.Fatalf("exact iff match must report owned: owned=%v supported=%v", owned, supported)
	}
	if owned, supported := procOwnsTunIfaceAt(procRoot, 1002, "opkgtun1"); !supported || owned {
		t.Fatalf("prefix mismatch must not report owned: owned=%v supported=%v", owned, supported)
	}

	// 3. /dev/net/tun fd exists, but fdinfo file missing/unreadable -> NOT owned.
	makeFakeTunProc(t, procRoot, 1003, 4, "usque", nil)
	if owned, supported := procOwnsTunIfaceAt(procRoot, 1003, "opkgtun10"); !supported || owned {
		t.Fatalf("unreadable fdinfo must not report owned: owned=%v supported=%v", owned, supported)
	}

	// 4. Exited/reaped PID under an existing procRoot -> supported=true, owned=false
	// (prevents TOCTOU false-ready on persistent tun when usque exits before TUNSETIFF).
	if owned, supported := procOwnsTunIfaceAt(procRoot, 9999, "opkgtun10"); owned || !supported {
		t.Fatalf("missing pid under existing procRoot must report owned=false, supported=true: owned=%v supported=%v", owned, supported)
	}

	// 5. Missing procRoot itself -> supported=false.
	if owned, supported := procOwnsTunIfaceAt(filepath.Join(procRoot, "no-such-proc"), 9999, "opkgtun10"); owned || supported {
		t.Fatalf("missing procRoot must report supported=false: owned=%v supported=%v", owned, supported)
	}
}

func TestWaitTunReadyForUsqueAt(t *testing.T) {
	ctx := context.Background()

	t.Run("absent iface succeeds immediately", func(t *testing.T) {
		procRoot := t.TempDir()
		sysNet := t.TempDir()
		if err := waitTunReadyForUsqueAt(ctx, procRoot, sysNet, "opkgtun10", 50*time.Millisecond); err != nil {
			t.Fatalf("expected nil for absent iface, got %v", err)
		}
	})

	t.Run("holderless persistent plain tun (NDMS OS 5) succeeds", func(t *testing.T) {
		procRoot := t.TempDir()
		sysNet := t.TempDir()
		if err := os.MkdirAll(filepath.Join(sysNet, "opkgtun10"), 0o755); err != nil {
			t.Fatal(err)
		}
		// Plain tun uevent has INTERFACE= and IFINDEX= but no DEVTYPE=.
		if err := os.WriteFile(filepath.Join(sysNet, "opkgtun10", "uevent"), []byte("INTERFACE=opkgtun10\nIFINDEX=12\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := waitTunReadyForUsqueAt(ctx, procRoot, sysNet, "opkgtun10", 50*time.Millisecond); err != nil {
			t.Fatalf("expected persistent plain tun without holder to be allowed, got %v", err)
		}
	})

	t.Run("tun held by another process is refused", func(t *testing.T) {
		procRoot := t.TempDir()
		sysNet := t.TempDir()
		if err := os.MkdirAll(filepath.Join(sysNet, "opkgtun10"), 0o755); err != nil {
			t.Fatal(err)
		}
		info := "iff:\topkgtun10\n"
		makeFakeTunProc(t, procRoot, 4321, 9, "foreign-vpn", &info)
		err := waitTunReadyForUsqueAt(ctx, procRoot, sysNet, "opkgtun10", 60*time.Millisecond)
		if err == nil {
			t.Fatal("expected error when another process holds opkgtun10")
		}
		if !strings.Contains(err.Error(), "foreign-vpn") || !strings.Contains(err.Error(), "4321") {
			t.Fatalf("expected holder comm and pid in error, got %v", err)
		}
	})

	t.Run("foreign DEVTYPE=amneziawg device is refused", func(t *testing.T) {
		procRoot := t.TempDir()
		sysNet := t.TempDir()
		if err := os.MkdirAll(filepath.Join(sysNet, "opkgtun10"), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(sysNet, "opkgtun10", "uevent"), []byte("DEVTYPE=amneziawg\nINTERFACE=opkgtun10\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		err := waitTunReadyForUsqueAt(ctx, procRoot, sysNet, "opkgtun10", 60*time.Millisecond)
		if err == nil {
			t.Fatal("expected error for DEVTYPE=amneziawg device")
		}
		if !strings.Contains(err.Error(), "amneziawg") {
			t.Fatalf("expected device type in error, got %v", err)
		}
	})
}
