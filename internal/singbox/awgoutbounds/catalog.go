// internal/singbox/awgoutbounds/catalog.go
package awgoutbounds

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
)

// AWGTunnelInfo is the projection of one managed AWG tunnel that the
// catalog needs. Adapter lives in cmd/awg-manager and pulls fields
// from storage.AWGTunnel + tunnel.NewNames / nwg.NewNWGNames.
type AWGTunnelInfo struct {
	ID           string
	Name         string
	BackendIface string // resolved kernel iface name (opkgtunN/awgmN for kernel, nwgN for NativeWG)
	DNS          string // AWGInterface.DNS as stored: comma-separated list, may be empty
}

// SystemTunnelInfo is the projection of one Keenetic-native (NDMS)
// WireGuard tunnel. Mirrors deviceproxy.SystemTunnel field-by-field.
type SystemTunnelInfo struct {
	ID            string
	InterfaceName string
	Description   string
}

// AWGTunnelStore returns managed AWG tunnels in storage. Implementation
// in cmd/awg-manager wraps storage.AWGTunnelStore.List().
type AWGTunnelStore interface {
	List(ctx context.Context) ([]AWGTunnelInfo, error)
}

// SystemTunnelQuery returns Keenetic-native WireGuard tunnels. Same
// shape as deviceproxy.SystemTunnelQuery — DI in main.go injects the
// same backing implementation into both.
type SystemTunnelQuery interface {
	List(ctx context.Context) ([]SystemTunnelInfo, error)
}

// enumerate — каталог интерфейсов AWG-туннелей: свои (ядро и NativeWG,
// подпись — имя туннеля) и системные WireGuard (подпись — описание или ID)
// без наших серверов. Дубль интерфейса — побеждает свой туннель (стабильный
// ID; системный список зависит от состояния NDMS).
//
// Сбой одного источника не опустошает каталог (I2): возвращается доступное
// вместе с ошибкой отказавшего источника — вызывающий пишет её в журнал.
func (s *ServiceImpl) enumerate(ctx context.Context) ([]AWGEntry, error) {
	var out []AWGEntry
	var errs []error
	seen := make(map[string]bool)

	if s.deps.AWGTunnels != nil {
		tuns, err := s.deps.AWGTunnels.List(ctx)
		if err != nil {
			errs = append(errs, err)
		}
		for _, t := range tuns {
			if t.BackendIface == "" || seen[t.BackendIface] {
				continue
			}
			seen[t.BackendIface] = true
			out = append(out, AWGEntry{
				Label:    t.Name,
				Kind:     "managed",
				Iface:    t.BackendIface,
				Resolver: firstIP(t.DNS),
			})
		}
	}

	if s.deps.SystemTunnels != nil {
		tuns, err := s.deps.SystemTunnels.List(ctx)
		if err != nil {
			errs = append(errs, fmt.Errorf("system tunnels: %w", err))
		}
		// Keenetic's NDMS exposes our servers identically to user-created
		// system tunnels — only the awg-manager settings know which is which.
		managedSet := make(map[string]bool)
		if s.deps.ManagedServers != nil {
			for _, name := range s.deps.ManagedServers.ManagedServerInterfaceNames(ctx) {
				if name != "" {
					managedSet[name] = true
				}
			}
		}
		for _, t := range tuns {
			if t.InterfaceName == "" || seen[t.InterfaceName] || managedSet[t.InterfaceName] {
				continue
			}
			// Defense-in-depth: сервер awg-manager всегда с описанием "AWGM ..."
			// (internal/managed/types.go::ManagedServerDescription).
			if strings.HasPrefix(t.Description, "AWGM") {
				continue
			}
			seen[t.InterfaceName] = true
			label := t.Description
			if label == "" {
				label = t.ID
			}
			out = append(out, AWGEntry{Label: label, Kind: "system", Iface: t.InterfaceName})
		}
	}

	return out, errors.Join(errs...)
}

// firstIP возвращает адрес DNS-сервера для outbound'а из списка DNS
// туннеля ("10.8.0.1, 1.0.0.1"). Сначала ищется первый IPv4 и только
// при его отсутствии берётся первый IPv6: у роутера IPv6 в туннеле
// чаще всего нет вовсе, а адрес уезжает в поле server DNS-сервера
// sing-box. Не-IP (имя хоста, мусор) пропускаются — там нужен именно
// IP. Пусто, если ничего не подошло.
func firstIP(dns string) string {
	var firstV6 string
	for _, part := range strings.Split(dns, ",") {
		part = strings.TrimSpace(part)
		ip := net.ParseIP(part)
		if ip == nil {
			continue
		}
		if ip.To4() != nil {
			return part
		}
		if firstV6 == "" {
			firstV6 = part
		}
	}
	return firstV6
}

// ifaceExists checks /sys/class/net/<name>. Override `sysClassNet`
// in tests to point at a tempdir.
func (s *ServiceImpl) ifaceExists(name string) bool {
	root := s.sysClassNet
	if root == "" {
		root = "/sys/class/net"
	}
	_, err := os.Stat(filepath.Join(root, name))
	return err == nil
}
