package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
)

// Облако KeenDNS раньше вели AWGM Route (группа c100d001) и sing-box (вывод
// трафика роутера в свой inbound). Обе реализации заменил модуль keendnscloud:
// переезд переносит включённую настройку в модуль и убирает следы прежних.
// ponytail: переезд можно удалить, когда версии с прежним KeenDNS уйдут из обращения.

const (
	legacySingboxCloudSlot = "09-keendns-cloud.json"
	legacySingboxCloudHook = "/opt/etc/ndm/netfilter.d/53-awgm-keendns-cloud.sh"
)

// chooseLegacyKeenDNS выбирает выход: сначала у работающего движка, затем у другого.
func chooseLegacyKeenDNS(engine, fircIface, singboxIface string) storage.KeenDNSCloudSettings {
	first, second := singboxIface, fircIface
	if engine == "firc" {
		first, second = fircIface, singboxIface
	}
	for _, iface := range []string{first, second} {
		if iface != "" {
			return storage.KeenDNSCloudSettings{Enabled: true, Interface: iface}
		}
	}
	return storage.KeenDNSCloudSettings{}
}

// legacyFircKeenDNSIface — первый интерфейс прежней цепочки KeenDNS в AWGM Route.
func legacyFircKeenDNSIface(extPath string) (string, error) {
	enabled, _, ifaces, err := fircmigrate.ReadLegacyKeenDNS(extPath)
	if err != nil || !enabled || len(ifaces) == 0 {
		return "", err
	}
	return ifaces[0], nil
}

// singboxIfaceForTag — интерфейс ProxyN туннеля или подписки sing-box.
func (a *app) singboxIfaceForTag(ctx context.Context, tag string) string {
	if a.singboxOp != nil {
		if list, err := a.singboxOp.ListTunnels(ctx); err == nil {
			for _, t := range list {
				if t.Tag == tag && t.KernelInterface != "" {
					return t.KernelInterface
				}
			}
		}
	}
	if a.subSvc != nil {
		for _, s := range a.subSvc.List() {
			if s.SelectorTag == tag && s.ProxyIndex >= 0 {
				return fmt.Sprintf("t2s%d", s.ProxyIndex)
			}
		}
	}
	return ""
}

// migrateLegacyKeenDNS переносит настройку один раз: пока модуль не настроен.
// Файлы прежнего sing-box убираются сразу — до его запуска. true — правила
// прежних реализаций ещё надо снять (после загрузки).
func (a *app) migrateLegacyKeenDNS(ctx context.Context) bool {
	st, err := a.settingsStore.Get()
	if err != nil || st == nil || st.KeenDNSCloud != nil {
		return false
	}
	// Нечитаемая прежняя настройка: переезд необратим, поэтому откладывается.
	fircIface, err := legacyFircKeenDNSIface(fircmigrate.LegacyExtPath)
	if err != nil {
		if a.bootLog != nil {
			a.bootLog.Warn("keendns-cloud", "", "прежняя настройка AWGM Route не прочитана, переезд отложен: "+err.Error())
		}
		return false
	}
	sbTag := strings.TrimSpace(st.SingboxRouter.LegacyKeenDNSCloudOutbound)
	sbIface := ""
	if sbTag != "" {
		if sbIface = a.singboxIfaceForTag(ctx, sbTag); sbIface == "" && a.bootLog != nil {
			a.bootLog.Warn("keendns-cloud", sbTag, "выход прежнего облака KeenDNS не найден, модуль выключен: выберите туннель в «Инструменты → KeenDNS»")
		}
	}
	cfg := chooseLegacyKeenDNS(st.SingboxRouter.RoutingEngine, fircIface, sbIface)
	if err := a.settingsStore.Update(func(s *storage.Settings) error {
		s.KeenDNSCloud = &cfg
		s.SingboxRouter.LegacyKeenDNSCloudOutbound = ""
		return nil
	}); err != nil {
		if a.bootLog != nil {
			a.bootLog.Warn("keendns-cloud", "", "переезд не записан: "+err.Error())
		}
		return false
	}
	if err := fircmigrate.ClearLegacyKeenDNS(fircmigrate.LegacyExtPath); err != nil && a.bootLog != nil {
		a.bootLog.Warn("keendns-cloud", "", "прежняя настройка AWGM Route не очищена: "+err.Error())
	}
	if a.singboxOp != nil {
		dir := a.singboxOp.ConfigDir()
		_ = os.Remove(filepath.Join(dir, legacySingboxCloudSlot))
		_ = os.Remove(filepath.Join(dir, "disabled", legacySingboxCloudSlot))
	}
	_ = os.Remove(legacySingboxCloudHook)
	if cfg.Enabled && a.bootLog != nil {
		a.bootLog.Info("keendns-cloud", cfg.Interface, "облако KeenDNS перенесено в «Инструменты → KeenDNS»")
	}
	return true
}

// teardownLegacyKeenDNS снимает правила прежних реализаций; повтор безвреден.
func teardownLegacyKeenDNS(ctx context.Context) error {
	run := func(name string, args ...string) error {
		_, err := exec.Run(ctx, name, args...)
		return err
	}
	for _, c := range []struct{ table, parent, chain string }{
		{"nat", "OUTPUT", "AWGM-KEENDNS-OUT"},
		{"mangle", "OUTPUT", "AWGM-KEENDNS-OUT-M"},
		{"mangle", "PREROUTING", "AWGM-KEENDNS-PRE"},
	} {
		for range 8 {
			if run("/opt/sbin/iptables", "-w", "-t", c.table, "-D", c.parent, "-j", c.chain) != nil {
				break
			}
		}
		_ = run("/opt/sbin/iptables", "-w", "-t", c.table, "-F", c.chain)
		_ = run("/opt/sbin/iptables", "-w", "-t", c.table, "-X", c.chain)
	}
	for range 8 {
		if run("/opt/sbin/ip", "-4", "rule", "del", "priority", "1090", "table", "101") != nil {
			break
		}
	}
	_ = run("/opt/sbin/ip", "-4", "route", "flush", "table", "101")
	_ = run("/opt/sbin/ipset", "destroy", "AWGM-SB-CLOUD-TMP")
	_ = run("/opt/sbin/ipset", "destroy", "AWGM-SB-CLOUD")
	// Прежний KeenDNS в AWGM Route: цепочка группы c100d001, затем её наборы —
	// занятый правилом набор ipset уничтожить не даст.
	var errs []error
	const chain = "FEXT_c100d001"
	if run("/opt/sbin/iptables", "-w", "-t", "mangle", "-S", chain) == nil {
		if err := run("/opt/sbin/iptables", "-w", "-t", "mangle", "-F", chain); err != nil {
			errs = append(errs, err)
		}
		_ = run("/opt/sbin/iptables", "-w", "-t", "mangle", "-X", chain)
	}
	for _, set := range []string{"FEXT_CLOUD_TMP", "FEXT_CLOUD"} {
		if run("/opt/sbin/ipset", "list", "-n", set) != nil {
			continue
		}
		if err := run("/opt/sbin/ipset", "destroy", set); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}
