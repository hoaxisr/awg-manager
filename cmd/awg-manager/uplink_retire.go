package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"sync/atomic"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/peersubnet"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/sys/iproute2"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// Удалённый Multi-WAN (Uplink) привязывал туннели к выбранному WAN. Разовая
// миграция убирает только его собственную механику: файлы, правила и маршруты,
// fwmark kernel-туннелей, служебные входы firc, адрес и DNS WAN у sing-box.
// Выход туннеля (connect via, ISPInterface, bind_interface, uplink fircd) не
// меняется: выбор пользователя и выбор Multi-WAN в записи неразличимы.
// ponytail: миграцию можно удалить, когда версии с Multi-WAN уйдут из обращения.

// legacyUplinkRouteProto — протокол маршрутов, которые ставил Multi-WAN.
const legacyUplinkRouteProto = "196"

type legacyUplinkTarget struct {
	Engine string `json:"engine"`
	Ref    string `json:"ref"`
	Kind   string `json:"kind,omitempty"`
}

type legacyUplinkPolicies struct {
	PendingRename *struct {
		To legacyUplinkTarget `json:"to"`
	} `json:"pendingRename,omitempty"`
	Policies []json.RawMessage `json:"policies"`
}

type legacyUplinkProfile struct {
	Ref, Interface, Peer string
	Mark, RetiringMark   uint32
	Table, Priority      int
}

// legacyUplinkRetire — сама миграция; действия над целями приходят снаружи,
// чтобы порядок и обработку ошибок можно было проверить без роутера. Каждое
// действие возвращает nil и тогда, когда цели уже нет: возвращать нечего.
type legacyUplinkRetire struct {
	dir string

	restartKernel func(ctx context.Context, ref string) error
	resetSingbox  func(ctx context.Context, refs []string) error
	resetSub      func(ctx context.Context, ref string) error
	resetFirc     func(ctx context.Context, refs []string) error
	ifaceExists   func(name string) bool
	run           func(ctx context.Context, name string, args ...string) error
	warn          func(target, msg string)
}

func (m *legacyUplinkRetire) policiesPath() string {
	return filepath.Join(m.dir, "uplink-policies.json")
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
		m.policiesPath(),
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

// Run снимает механику Multi-WAN с его целей. Политики прошедших целей
// вычёркиваются сразу: повтор на следующем старте трогает только не прошедшие.
func (m *legacyUplinkRetire) Run(ctx context.Context) error {
	if !m.pending() {
		return nil
	}
	var errs []error
	fail := func(target string, err error) bool {
		if err == nil {
			return false
		}
		errs = append(errs, fmt.Errorf("%s: %w", target, err))
		m.warn(target, err.Error())
		return true
	}

	// Правила и маршруты — состояние ядра до перезагрузки: снимаются без отказа.
	profiles := map[string]map[string]legacyUplinkProfile{}
	for engine, path := range m.registries() {
		p, err := readLegacyUplinkRegistry(path)
		fail("registry "+engine, err)
		profiles[engine] = p
		for _, c := range p {
			m.dropRoutes(ctx, c)
		}
	}
	for _, c := range profiles["kernel-amneziawg"] {
		if c.Interface != "" && m.ifaceExists(c.Interface) {
			fail("fwmark "+c.Ref, m.run(ctx, "/opt/sbin/awg", "set", c.Interface, "fwmark", "off"))
		}
	}

	doc, err := readLegacyUplinkPolicies(m.policiesPath())
	if fail("policies", err) {
		return errors.Join(errs...)
	}
	var remaining []json.RawMessage
	var singboxRefs, fircRefs []string
	var singboxRaw, fircRaw []json.RawMessage
	for _, raw := range doc.Policies {
		var p struct {
			Target legacyUplinkTarget `json:"target"`
		}
		if json.Unmarshal(raw, &p) != nil || p.Target.Ref == "" {
			continue
		}
		t := p.Target
		name := t.Engine + "/" + t.Ref
		var err error
		switch {
		case t.Engine == "kernel-amneziawg":
			// Без таблицы Multi-WAN маршрут к серверу ставит сам туннель.
			err = m.restartKernel(ctx, t.Ref)
		case t.Engine == "wireguard" || t.Engine == "system-wireguard":
			continue // connect via остаётся в NDMS, свои правила сняты выше
		case t.Engine == "sing-box" && t.Kind == "subscription":
			err = m.resetSub(ctx, t.Ref)
		case t.Engine == "sing-box":
			singboxRefs, singboxRaw = append(singboxRefs, t.Ref), append(singboxRaw, raw)
			continue
		case t.Engine == "firc":
			fircRefs, fircRaw = append(fircRefs, t.Ref), append(fircRaw, raw)
			continue
		default:
			m.warn(name, "неизвестная цель пропущена")
			continue
		}
		if fail(name, err) {
			remaining = append(remaining, raw)
		}
	}
	// Незавершённое переименование: outbound мог уже носить новое имя.
	if r := doc.PendingRename; r != nil && r.To.Engine == "sing-box" && r.To.Kind == "" && r.To.Ref != "" {
		singboxRefs = append(singboxRefs, r.To.Ref)
	}
	// sing-box вызывается и без своих целей: снимает DNS-записи Multi-WAN.
	if fail("sing-box", m.resetSingbox(ctx, singboxRefs)) {
		remaining = append(remaining, singboxRaw...)
	}
	if fail("firc", m.resetFirc(ctx, fircRefs)) {
		remaining = append(remaining, fircRaw...)
	}

	if len(errs) > 0 {
		if err := writeLegacyUplinkPolicies(m.policiesPath(), remaining); err != nil {
			errs = append(errs, err)
		}
		return errors.Join(errs...)
	}
	for _, p := range m.leftovers() {
		if err := os.RemoveAll(p); err != nil {
			return err
		}
	}
	return nil
}

func (m *legacyUplinkRetire) dropRoutes(ctx context.Context, c legacyUplinkProfile) {
	if c.Table <= 0 || c.Priority <= 0 {
		return
	}
	table, pref := strconv.Itoa(c.Table), strconv.Itoa(c.Priority)
	for _, fam := range []string{"-4", "-6"} {
		for _, mark := range []uint32{c.Mark, c.RetiringMark} {
			if mark == 0 {
				continue
			}
			// Точная форма: приоритет мог занять и чужой.
			for range 8 {
				if m.run(ctx, iproute2.Path, fam, "rule", "del", "pref", pref, "fwmark", fmt.Sprintf("0x%x", mark), "lookup", table) != nil {
					break
				}
			}
		}
		_ = m.run(ctx, iproute2.Path, fam, "route", "flush", "table", table, "proto", legacyUplinkRouteProto)
	}
}

func readLegacyUplinkPolicies(path string) (legacyUplinkPolicies, error) {
	var d legacyUplinkPolicies
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return d, nil
	}
	if err != nil {
		return d, err
	}
	if err := json.Unmarshal(raw, &d); err != nil {
		// Битые политики не прочесть уже никогда: целей нет, остальное убирается.
		return legacyUplinkPolicies{}, nil
	}
	return d, nil
}

func writeLegacyUplinkPolicies(path string, policies []json.RawMessage) error {
	if policies == nil {
		policies = []json.RawMessage{}
	}
	b, err := json.MarshalIndent(map[string]any{"schemaVersion": 3, "policies": policies}, "", "  ")
	if err != nil {
		return err
	}
	return storage.AtomicWritePerm(path, b, 0o600)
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
		return nil, nil // битый реестр: правила уйдут с перезагрузкой
	}
	return d.Profiles, nil
}

// gone — цели уже нет: туннель, интерфейс, пир или подписка удалены.
func legacyUplinkGone(err error) bool {
	var nf *subscription.NotFoundError
	return errors.Is(err, storage.ErrNotFound) || errors.Is(err, tunnel.ErrInterfaceGone) ||
		errors.Is(err, peersubnet.ErrPeerNotFound) || errors.As(err, &nf)
}

func legacyUplinkDone(err error) error {
	if legacyUplinkGone(err) {
		return nil
	}
	return err
}

// retireLegacyUplink собирает миграцию из сервисов приложения и запускает её
// в фоне после загрузки: ей нужны готовые NDMS, туннели, sing-box и fircd.
func (a *app) retireLegacyUplink() {
	retired := make(chan struct{})
	a.uplinkRetired = retired
	m := &legacyUplinkRetire{
		dir: a.dataDir,
		warn: func(target, msg string) {
			if a.bootLog != nil {
				a.bootLog.Warn("multiwan-retire", target, msg)
			}
		},
		ifaceExists: func(name string) bool {
			_, err := os.Stat(filepath.Join("/sys/class/net", name))
			return err == nil
		},
		run: func(ctx context.Context, name string, args ...string) error {
			_, err := exec.Run(ctx, name, args...)
			return err
		},
		restartKernel: func(ctx context.Context, ref string) error {
			return legacyUplinkDone(a.restartRunningTunnel(ctx, ref))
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
			return legacyUplinkDone(a.subSvc.ReleaseLegacyWAN(ctx, ref))
		},
		resetFirc: func(_ context.Context, refs []string) error {
			return releaseLegacyFircWAN(a.legacyFircHold, fircmigrate.LegacyTunnelsPath, fircmigrate.LegacyWANInboundsPath, refs,
				func(msg string) {
					if a.bootLog != nil {
						a.bootLog.Info("multiwan-retire", "firc", msg)
					}
				})
		},
	}
	if !m.pending() {
		close(retired)
		return
	}
	go func() {
		defer close(retired)
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		for atomic.LoadInt32(&a.bootDone) == 0 {
			select {
			case <-a.shutdownCtx.Done():
				return
			case <-ticker.C:
			}
		}
		ctx, cancel := context.WithTimeout(a.shutdownCtx, 2*time.Minute)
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

// legacyFircHold сообщает, стоит ли прежний рантайм firc (состояние legacy), и при
// legacy держит общий лок пакета и переезда, пока не вызван unlock. err — состояние
// не определить сейчас (лок занят, ошибка детектора): повтор на следующем старте.
type legacyFircHold func() (unlock func(), legacy bool, err error)

// releaseLegacyFircWAN снимает служебные входы Multi-WAN в файлах прежнего
// рантайма. Те же пути после переезда принадлежат демону пакета firc, поэтому
// запись — только при legacy и под локом. Не legacy — снимать нечего, уборка
// считается сделанной. Без hold состояние неизвестно: отказ, чтобы ни записать
// в файлы нового демона, ни отметить уборку сделанной при живом прежнем рантайме.
func releaseLegacyFircWAN(hold legacyFircHold, tunnelsPath, inboundsPath string, refs []string, note func(msg string)) error {
	if len(refs) == 0 {
		if _, err := os.Lstat(inboundsPath); errors.Is(err, os.ErrNotExist) {
			return nil
		}
	}
	if hold == nil {
		return errors.New("состояние пакета firc не определено")
	}
	unlock, legacy, err := hold()
	if err != nil {
		return err
	}
	if !legacy {
		note("прежний рантайм firc не установлен: служебные входы Multi-WAN снимать не у кого")
		return nil
	}
	defer unlock()
	return fircmigrate.ReleaseLegacyWAN(tunnelsPath, inboundsPath, refs)
}

// resetTunnelToAuto снимает выбор WAN у туннеля и, если он работает,
// перезапускает его, чтобы маршрут к серверу пошёл системным маршрутом.
// restartRunningTunnel перезапускает работающий туннель, не меняя его настроек.
func (a *app) restartRunningTunnel(ctx context.Context, ref string) error {
	if a.orch != nil {
		a.orch.RefreshTunnelState(ref)
	}
	if a.tunnelService == nil || a.tunnelService.GetState(ctx, ref).State != tunnel.StateRunning {
		return nil
	}
	return a.tunnelService.Restart(ctx, ref)
}
