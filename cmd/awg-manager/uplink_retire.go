package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// Удалённый Multi-WAN (Uplink) привязывал туннели к выбранному WAN. Разовая
// миграция возвращает каждую его цель на «Авто» — системный маршрут по
// умолчанию — и убирает его файлы и правила маршрутизации. Цели берутся из его
// политик: выбор пользователя и выбор Multi-WAN в хранилище неразличимы.
// ponytail: миграцию можно удалить, когда версии с Multi-WAN уйдут из обращения.

// legacyUplinkRouteProto — протокол маршрутов, которые ставил Multi-WAN.
const legacyUplinkRouteProto = "196"

type legacyUplinkTarget struct {
	Engine string `json:"engine"`
	Ref    string `json:"ref"`
	Kind   string `json:"kind,omitempty"`
}

type legacyUplinkProfile struct {
	Ref, Interface, Peer string
	Mark, RetiringMark   uint32
	Table, Priority      int
	KernelPhase          string
}

// legacyUplinkRetire — сама миграция; действия над целями приходят снаружи,
// чтобы порядок и обработку ошибок можно было проверить без роутера.
type legacyUplinkRetire struct {
	dir string

	resetKernel  func(ctx context.Context, ref string) error
	resetNative  func(ctx context.Context, ref string) error
	resetSystem  func(ctx context.Context, ref, peer string) error
	resetSingbox func(ctx context.Context, refs []string) error
	resetSub     func(ctx context.Context, ref string) error
	resetFirc    func(ctx context.Context, refs []string) error
	run          func(ctx context.Context, name string, args ...string) error
	warn         func(target, msg string)
}

func (m *legacyUplinkRetire) registries() map[string]string {
	return map[string]string{
		"wireguard":        filepath.Join(m.dir, "uplink-wireguard.json"),
		"kernel-amneziawg": filepath.Join(m.dir, "uplink-kernel-amneziawg", "uplink-wireguard.json"),
		"system-wireguard": filepath.Join(m.dir, "uplink-system-wireguard", "uplink-wireguard.json"),
	}
}

func (m *legacyUplinkRetire) leftovers() []string {
	paths := []string{
		filepath.Join(m.dir, "uplink-policies.json"),
		filepath.Join(m.dir, "uplink-wan-dns.json"),
		filepath.Join(m.dir, "uplink-wireguard.json"),
		filepath.Join(m.dir, "uplink-wireguard-bindings"),
		filepath.Join(m.dir, "uplink-kernel-amneziawg"),
		filepath.Join(m.dir, "uplink-system-wireguard"),
	}
	quarantined, _ := filepath.Glob(filepath.Join(m.dir, "uplink-*.json.corrupt-*"))
	return append(paths, quarantined...)
}

// pending — есть ли что убирать; без файлов Multi-WAN миграция ничего не делает.
func (m *legacyUplinkRetire) pending() bool {
	for _, p := range m.leftovers() {
		if _, err := os.Lstat(p); err == nil {
			return true
		}
	}
	return false
}

func (m *legacyUplinkRetire) Run(ctx context.Context) error {
	if !m.pending() {
		return nil
	}
	var errs []error
	fail := func(target string, err error) {
		if err != nil {
			errs = append(errs, fmt.Errorf("%s: %w", target, err))
			m.warn(target, err.Error())
		}
	}

	profiles := map[string]map[string]legacyUplinkProfile{}
	for engine, path := range m.registries() {
		p, err := readLegacyUplinkRegistry(path)
		fail("registry "+engine, err)
		profiles[engine] = p
		for _, c := range p {
			fail("routes "+c.Ref, m.dropRoutes(ctx, c))
		}
	}
	for _, c := range profiles["kernel-amneziawg"] {
		fail("fwmark "+c.Ref, m.run(ctx, "/opt/sbin/awg", "set", c.Interface, "fwmark", "off"))
	}

	targets, err := readLegacyUplinkPolicies(filepath.Join(m.dir, "uplink-policies.json"))
	fail("policies", err)
	var singboxRefs, fircRefs []string
	for _, t := range targets {
		name := t.Engine + "/" + t.Ref
		switch {
		case t.Engine == "kernel-amneziawg":
			fail(name, m.resetKernel(ctx, t.Ref))
		case t.Engine == "wireguard":
			fail(name, m.resetNative(ctx, t.Ref))
		case t.Engine == "system-wireguard":
			peer := profiles["system-wireguard"][t.Ref].Peer
			if peer == "" {
				m.warn(name, "ключ пира не записан, connect via не снят")
				continue
			}
			fail(name, m.resetSystem(ctx, t.Ref, peer))
		case t.Engine == "sing-box" && t.Kind == "subscription":
			fail(name, m.resetSub(ctx, t.Ref))
		case t.Engine == "sing-box":
			singboxRefs = append(singboxRefs, t.Ref)
		case t.Engine == "firc":
			fircRefs = append(fircRefs, t.Ref)
		default:
			m.warn(name, "неизвестная цель пропущена")
		}
	}
	// sing-box вызывается всегда: он же убирает DNS-записи Multi-WAN у подписок.
	fail("sing-box", m.resetSingbox(ctx, singboxRefs))
	fail("firc", m.resetFirc(ctx, fircRefs))

	if len(errs) > 0 {
		return errors.Join(errs...) // файлы остаются: следующий старт повторит
	}
	for _, p := range m.leftovers() {
		if err := os.RemoveAll(p); err != nil {
			return err
		}
	}
	return nil
}

func (m *legacyUplinkRetire) dropRoutes(ctx context.Context, c legacyUplinkProfile) error {
	if c.Table <= 0 || c.Priority <= 0 {
		return nil
	}
	table, pref := strconv.Itoa(c.Table), strconv.Itoa(c.Priority)
	var errs []error
	for _, fam := range []string{"-4", "-6"} {
		for _, mark := range []uint32{c.Mark, c.RetiringMark} {
			if mark == 0 {
				continue
			}
			// Правила снимаются точной формой: приоритет мог занять и чужой.
			for range 8 {
				if m.run(ctx, "ip", fam, "rule", "del", "pref", pref, "fwmark", fmt.Sprintf("0x%x", mark), "lookup", table) != nil {
					break
				}
			}
		}
		if err := m.run(ctx, "ip", fam, "route", "flush", "table", table, "proto", legacyUplinkRouteProto); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}

func readLegacyUplinkPolicies(path string) ([]legacyUplinkTarget, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var d struct {
		Policies []struct {
			Target legacyUplinkTarget `json:"target"`
		} `json:"policies"`
	}
	if err := json.Unmarshal(raw, &d); err != nil {
		return nil, err
	}
	out := make([]legacyUplinkTarget, 0, len(d.Policies))
	for _, p := range d.Policies {
		if p.Target.Ref != "" {
			out = append(out, p.Target)
		}
	}
	return out, nil
}

func readLegacyUplinkRegistry(path string) (map[string]legacyUplinkProfile, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var d struct {
		Profiles map[string]legacyUplinkProfile `json:"profiles"`
	}
	if err := json.Unmarshal(raw, &d); err != nil {
		return nil, err
	}
	return d.Profiles, nil
}

// retireLegacyUplink собирает миграцию из сервисов приложения и запускает её
// в фоне: ей нужны работающие NDMS, sing-box и fircd.
func (a *app) retireLegacyUplink() {
	m := &legacyUplinkRetire{
		dir: a.dataDir,
		warn: func(target, msg string) {
			if a.bootLog != nil {
				a.bootLog.Warn("multiwan-retire", target, msg)
			}
		},
		run: func(ctx context.Context, name string, args ...string) error {
			_, err := exec.Run(ctx, name, args...)
			return err
		},
		resetKernel: func(ctx context.Context, ref string) error {
			if err := a.resetTunnelISP(ref); err != nil {
				return err
			}
			if a.tunnelService == nil || a.tunnelService.GetState(ctx, ref).State != tunnel.StateRunning {
				return nil
			}
			return a.tunnelService.Restart(ctx, ref)
		},
		resetNative: func(ctx context.Context, ref string) error {
			if err := a.resetTunnelISP(ref); err != nil {
				return err
			}
			t, err := a.awgStore.Get(ref)
			if errors.Is(err, storage.ErrNotFound) {
				return nil
			}
			if err != nil || !t.Enabled || a.nwgOp == nil {
				return err
			}
			return a.nwgOp.ClearConnectVia(ctx, t)
		},
		resetSystem: func(ctx context.Context, ref, peer string) error {
			n, err := strconv.Atoi(strings.TrimPrefix(ref, "Wireguard"))
			if err != nil || a.nwgOp == nil {
				return fmt.Errorf("системный туннель %q недоступен", ref)
			}
			t := &storage.AWGTunnel{ID: ref, Backend: "systemwg", NWGIndex: n}
			t.Peer.PublicKey = peer
			return a.nwgOp.ClearConnectVia(ctx, t)
		},
		resetSingbox: func(ctx context.Context, refs []string) error {
			if a.singboxOp == nil {
				return nil
			}
			return a.singboxOp.ReleaseLegacyWAN(ctx, refs)
		},
		resetSub: func(ctx context.Context, ref string) error {
			if a.subSvc == nil {
				return nil
			}
			return a.subSvc.ReleaseLegacyWAN(ctx, ref)
		},
		resetFirc: func(ctx context.Context, refs []string) error {
			if a.fircOp == nil {
				return nil
			}
			return a.fircOp.ReleaseLegacyWAN(ctx, refs)
		},
	}
	if !m.pending() {
		return
	}
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
		defer cancel()
		if err := m.Run(ctx); err != nil {
			m.warn("", "Multi-WAN снят не полностью, повтор при следующем старте: "+err.Error())
			return
		}
		if a.bootLog != nil {
			a.bootLog.Info("multiwan-retire", "", "туннели Multi-WAN возвращены на системный маршрут")
		}
	}()
}

func (a *app) resetTunnelISP(ref string) error {
	if a.awgStore == nil {
		return nil
	}
	err := a.awgStore.Update(ref, func(t *storage.AWGTunnel) error {
		if t.ISPInterface == "" && t.ISPInterfaceLabel == "" {
			return storage.ErrNoChange
		}
		t.ISPInterface, t.ISPInterfaceLabel = "", ""
		return nil
	})
	if errors.Is(err, storage.ErrNotFound) {
		return nil // туннель удалён: возвращать нечего
	}
	return err
}
