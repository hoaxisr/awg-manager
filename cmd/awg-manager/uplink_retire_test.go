package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/peersubnet"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

type retireRecorder struct {
	calls []string
	fail  map[string]bool
}

func (r *retireRecorder) do(name string) error {
	r.calls = append(r.calls, name)
	if r.fail[name] {
		return errors.New("boom")
	}
	return nil
}

func newTestRetire(t *testing.T, dir string, r *retireRecorder) *legacyUplinkRetire {
	t.Helper()
	return &legacyUplinkRetire{
		dir:          dir,
		resetKernel:  func(_ context.Context, ref string) error { return r.do("kernel:" + ref) },
		resetNative:  func(_ context.Context, ref string) error { return r.do("native:" + ref) },
		resetSystem:  func(_ context.Context, ref, peer string) error { return r.do("system:" + ref + ":" + peer) },
		resetSingbox: func(_ context.Context, refs []string) error { return r.do("singbox:" + strings.Join(refs, ",")) },
		resetSub:     func(_ context.Context, ref string) error { return r.do("sub:" + ref) },
		resetFirc:    func(_ context.Context, refs []string) error { return r.do("firc:" + strings.Join(refs, ",")) },
		ifaceExists:  func(name string) bool { return name != "gone0" },
		run: func(_ context.Context, name string, args ...string) error {
			return r.do(name + " " + strings.Join(args, " "))
		},
		warn: func(target, msg string) { r.calls = append(r.calls, "warn:"+target) },
	}
}

func writeRetireFixture(t *testing.T, dir string) {
	t.Helper()
	files := map[string]string{
		"uplink-policies.json": `{"schemaVersion":3,"policies":[
			{"id":"1","target":{"engine":"kernel-amneziawg","ref":"awg1"},"enabled":true},
			{"id":"2","target":{"engine":"wireguard","ref":"awg2"},"enabled":false},
			{"id":"3","target":{"engine":"system-wireguard","ref":"Wireguard3"},"enabled":true},
			{"id":"4","target":{"engine":"sing-box","ref":"out"},"enabled":true},
			{"id":"5","target":{"engine":"sing-box","ref":"sub1","kind":"subscription"},"enabled":true},
			{"id":"6","target":{"engine":"firc","ref":"t1"},"enabled":true}]}`,
		"uplink-wan-dns.json":                           `{}`,
		"uplink-wireguard.json":                         `{"version":1,"profiles":{"awg2":{"Ref":"awg2","Interface":"nwg2","Mark":4096,"Table":120,"Priority":20}}}`,
		"uplink-wireguard-bindings/61776732.json":       `{}`,
		"uplink-kernel-amneziawg/uplink-wireguard.json": `{"version":1,"profiles":{"awg1":{"Ref":"awg1","Interface":"opkgtun1","Mark":1096286209,"Table":121,"Priority":21}}}`,
		"uplink-system-wireguard/uplink-wireguard.json": `{"version":1,"profiles":{"Wireguard3":{"Ref":"Wireguard3","Interface":"nwg3","Peer":"PEERKEY","Mark":4097,"RetiringMark":4098,"Table":122,"Priority":22}}}`,
		"uplink-policies.json.corrupt-1700000000":       `x`,
	}
	for name, body := range files {
		p := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
}

func TestLegacyUplinkRetire_ResetsEveryTargetAndRemovesFiles(t *testing.T) {
	dir := t.TempDir()
	writeRetireFixture(t, dir)
	r := &retireRecorder{}
	m := newTestRetire(t, dir, r)
	if err := m.Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"kernel:awg1", "native:awg2", "system:Wireguard3:PEERKEY", "sub:sub1", "singbox:out", "firc:t1",
		"/opt/sbin/awg set opkgtun1 fwmark off",
		"/opt/sbin/ip -4 rule del pref 20 fwmark 0x1000 lookup 120",
		"/opt/sbin/ip -6 route flush table 120 proto 196",
		"/opt/sbin/ip -4 rule del pref 22 fwmark 0x1002 lookup 122",
	} {
		if !slices.Contains(r.calls, want) {
			t.Errorf("missing %q in %q", want, r.calls)
		}
	}
	entries, _ := os.ReadDir(dir)
	if len(entries) != 0 {
		t.Errorf("leftovers: %v", entries)
	}
	r.calls = nil
	if err := m.Run(context.Background()); err != nil || len(r.calls) != 0 {
		t.Errorf("second run: err=%v calls=%v", err, r.calls)
	}
}

func TestLegacyUplinkRetire_FailureKeepsFilesAndOtherTargets(t *testing.T) {
	dir := t.TempDir()
	writeRetireFixture(t, dir)
	r := &retireRecorder{fail: map[string]bool{"native:awg2": true}}
	m := newTestRetire(t, dir, r)
	if err := m.Run(context.Background()); err == nil {
		t.Fatal("error expected")
	}
	if !slices.Contains(r.calls, "firc:t1") || !slices.Contains(r.calls, "sub:sub1") {
		t.Errorf("a failing target stopped the others: %v", r.calls)
	}
	raw, err := os.ReadFile(filepath.Join(dir, "uplink-policies.json"))
	if err != nil {
		t.Fatalf("policies removed after a failure: %v", err)
	}
	if !strings.Contains(string(raw), `"awg2"`) || strings.Contains(string(raw), `"awg1"`) || strings.Contains(string(raw), `"t1"`) {
		t.Errorf("policies after a failure must keep only the failed target: %s", raw)
	}
	// Повтор трогает только не прошедшую цель.
	r.calls, r.fail = nil, nil
	if err := m.Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	for _, c := range r.calls {
		if strings.HasPrefix(c, "kernel:") || strings.HasPrefix(c, "sub:") || c == "firc:t1" {
			t.Errorf("retry reset a target that already succeeded: %q", c)
		}
	}
	if !slices.Contains(r.calls, "native:awg2") {
		t.Errorf("retry skipped the failed target: %v", r.calls)
	}
	if entries, _ := os.ReadDir(dir); len(entries) != 0 {
		t.Errorf("leftovers after a successful retry: %v", entries)
	}
}

func TestLegacyUplinkRetire_FwmarkOnlyOnExistingInterface(t *testing.T) {
	dir := t.TempDir()
	if err := os.MkdirAll(filepath.Join(dir, "uplink-kernel-amneziawg"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "uplink-kernel-amneziawg", "uplink-wireguard.json"),
		[]byte(`{"profiles":{"a":{"Ref":"a","Interface":"gone0","Mark":1,"Table":100,"Priority":1}}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	r := &retireRecorder{}
	if err := newTestRetire(t, dir, r).Run(context.Background()); err != nil {
		t.Fatal(err)
	}
	for _, c := range r.calls {
		if strings.Contains(c, "fwmark off") {
			t.Errorf("fwmark on a missing interface: %q", c)
		}
	}
}

func TestLegacyUplinkDone(t *testing.T) {
	for _, err := range []error{storage.ErrNotFound, tunnel.ErrInterfaceGone, peersubnet.ErrPeerNotFound, &subscription.NotFoundError{ID: "x"}} {
		if legacyUplinkDone(fmt.Errorf("wrap: %w", err)) != nil {
			t.Errorf("%v must count as done", err)
		}
	}
	if legacyUplinkDone(errors.New("rci timeout")) == nil {
		t.Error("a real failure must be kept")
	}
}

func TestLegacyUplinkRetire_NothingToDo(t *testing.T) {
	r := &retireRecorder{}
	if err := newTestRetire(t, t.TempDir(), r).Run(context.Background()); err != nil || len(r.calls) != 0 {
		t.Errorf("err=%v calls=%v", err, r.calls)
	}
}
