package main

import (
	"bytes"
	"context"
	"errors"
	"net"
	"net/netip"
	"os"
	"runtime"
	"sort"
	"strings"
	"sync/atomic"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/keendnscloud"
	"github.com/hoaxisr/awg-manager/internal/routing"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/cloudagent"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
)

const keendnsCloudHookPath = "/opt/etc/ndm/netfilter.d/52-awgm-keendns-cloud.sh"

// setupKeenDNSCloud собирает модуль KeenDNS Cloud, отдаёт его API и после
// загрузки применяет сохранённую настройку.
func (a *app) setupKeenDNSCloud() {
	hook := ""
	if runtime.GOOS == "linux" {
		if st, err := os.Stat("/opt/etc/ndm/netfilter.d"); err == nil && st.IsDir() {
			hook = keendnsCloudHookPath
		}
	}
	m := keendnscloud.New(a.keendnsCloudDeps(hook))
	a.srv.SetKeenDNSCloudHandler(api.NewKeenDNSCloudHandler(a.settingsStore, m, a.keendnsCloudCandidates))
	// Переезд — до запуска sing-box: прежний слот облака не должен попасть в его конфиг.
	legacyLeft := a.migrateLegacyKeenDNS(a.shutdownCtx)
	go func() {
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		for atomic.LoadInt32(&a.bootDone) == 0 {
			select {
			case <-a.shutdownCtx.Done():
				return
			case <-ticker.C:
			}
		}
		if legacyLeft && runtime.GOOS == "linux" {
			if err := teardownLegacyKeenDNS(a.shutdownCtx); err != nil && a.bootLog != nil {
				a.bootLog.Warn("keendns-cloud", "", "правила прежнего KeenDNS сняты не полностью: "+err.Error())
			}
		}
		if cfg, ok := loadNormalizedKeenDNSCloudConfig(a.settingsStore, func(msg string) {
			if a.bootLog != nil {
				a.bootLog.Warn("keendns-cloud", "", msg)
			}
		}); ok {
			if err := m.Apply(a.shutdownCtx, cfg); err != nil && a.bootLog != nil {
				a.bootLog.Warn("keendns-cloud", "", "не применено: "+err.Error())
			}
		}
		m.Run(a.shutdownCtx)
	}()
}

// keendnsCloudDeps — всё, чем модуль облака обращается к роутеру.
func (a *app) keendnsCloudDeps(hook string) keendnscloud.Deps {
	return keendnscloud.Deps{
		Run: func(ctx context.Context, stdin, name string, args ...string) error {
			opts := exec.Options{Timeout: 10 * time.Second}
			if stdin != "" {
				opts.Stdin = bytes.NewBufferString(stdin)
			}
			_, err := exec.RunWithOptions(ctx, name, args, opts)
			return err
		},
		Relays:       a.keendnsRelays,
		CloudTargets: a.keendnsCloudTargets,
		Lookup: func(ctx context.Context, host string) ([]netip.Addr, error) {
			return net.DefaultResolver.LookupNetIP(ctx, "ip4", host)
		},
		ResetAgent: func(ctx context.Context) { _, _ = cloudagent.Reset(ctx) },
		Output: func(ctx context.Context, name string, args ...string) (string, error) {
			res, err := exec.Run(ctx, name, args...)
			if res == nil {
				return "", err
			}
			return res.Stdout, err
		},
		Usable:   keendnsIfaceUsable,
		HookPath: hook,
		Warn: func(msg string) {
			if a.bootLog != nil {
				a.bootLog.Warn("keendns-cloud", "", msg)
			}
		},
	}
}

// keendnsRelays — реле из /show/ndns: адреса и имена.
func (a *app) keendnsRelays(ctx context.Context) ([]netip.Addr, []string, error) {
	if a.ndmsQueries == nil || a.ndmsQueries.KeenDNS == nil {
		return nil, nil, nil
	}
	info, err := a.ndmsQueries.KeenDNS.GetFresh(ctx)
	if err != nil || info == nil {
		return nil, nil, err
	}
	var out []netip.Addr
	for _, ep := range info.RelayEndpoints {
		out = append(out, ep.Addr())
	}
	for _, s := range info.RelayIPs {
		if ip, err := netip.ParseAddr(s); err == nil {
			out = append(out, ip)
		}
	}
	return out, info.RelayDomains, nil
}

// keendnsCloudTargets — адреса серверов облака из /show/cloud.
func (a *app) keendnsCloudTargets(ctx context.Context) ([]netip.Addr, error) {
	if a.ndmsQueries == nil || a.ndmsQueries.KeenDNS == nil {
		return nil, nil
	}
	return a.ndmsQueries.KeenDNS.GetCloudTargets(ctx)
}

// loadNormalizedKeenDNSCloudConfig атомарно нормализует устаревшее NDMS-имя
// интерфейса (OpkgTunN → opkgtunN, ProxyN → t2sN, WireguardN → nwgN) с
// copy-on-write и возвращает актуальный конфиг для m.Apply.
func loadNormalizedKeenDNSCloudConfig(
	store *storage.SettingsStore,
	warn func(string),
) (keendnscloud.Config, bool) {
	var cfg keendnscloud.Config
	var hasCfg bool
	err := store.Update(func(s *storage.Settings) error {
		if s.KeenDNSCloud == nil {
			return storage.ErrNoChange
		}
		hasCfg = true
		norm := api.NormalizeKeenDNSCloudInterface(s.KeenDNSCloud.Interface)
		cfg = keendnscloud.Config{Enabled: s.KeenDNSCloud.Enabled, Interface: norm}
		if norm == s.KeenDNSCloud.Interface {
			return storage.ErrNoChange
		}
		next := *s.KeenDNSCloud
		next.Interface = norm
		s.KeenDNSCloud = &next
		return nil
	})
	if err != nil && !errors.Is(err, storage.ErrNoChange) {
		if warn != nil {
			warn("нормализация интерфейса не сохранена: " + err.Error())
		}
		if st, gerr := store.Get(); gerr == nil && st.KeenDNSCloud != nil {
			return keendnscloud.Config{
				Enabled:   st.KeenDNSCloud.Enabled,
				Interface: api.NormalizeKeenDNSCloudInterface(st.KeenDNSCloud.Interface),
			}, true
		}
		return keendnscloud.Config{}, false
	}
	return cfg, hasCfg
}

// keendnsIfaceUsable проверяет, что интерфейс ядра поднят, имеет несущую и IPv4-адрес.
func keendnsIfaceUsable(name string) bool {
	i, err := net.InterfaceByName(name)
	if err != nil || i.Flags&net.FlagUp == 0 || i.Flags&net.FlagRunning == 0 {
		return false
	}
	addrs, _ := i.Addrs()
	for _, a := range addrs {
		if n, ok := a.(*net.IPNet); ok && n.IP.To4() != nil {
			return true
		}
	}
	return false
}

// keendnsCloudCandidates — туннели ядра, через которые можно пустить облако
// (и служебные загрузки — downloadTunnelIfaces): туннели панели и системные
// интерфейсы из каталога маршрутизации (в именах ядра), туннели AWGM Route
// (tunvlessN) и ProxyN sing-box (t2sN).
func (a *app) keendnsCloudCandidates(ctx context.Context) []api.KeenDNSCloudCandidate {
	var cat routing.Catalog
	if a.catalog != nil {
		cat = a.catalog
	}
	ifaces, _ := net.Interfaces()
	return buildKeenDNSCloudCandidates(ctx, cat, ifaces, keendnsIfaceUsable)
}

func buildKeenDNSCloudCandidates(
	ctx context.Context,
	catalog routing.Catalog,
	netIfaces []net.Interface,
	usable func(string) bool,
) []api.KeenDNSCloudCandidate {
	if usable == nil {
		usable = func(string) bool { return false }
	}
	var out []api.KeenDNSCloudCandidate
	seen := map[string]bool{}
	if catalog != nil {
		for _, e := range catalog.ListAll(ctx) {
			if (e.Type != "managed" && e.Type != "system") || e.Server {
				continue
			}
			iface := e.Iface
			if e.Type == "system" {
				resolved, err := catalog.GetKernelIfaceName(ctx, e.ID)
				if err != nil {
					continue
				}
				iface = resolved
			}
			if iface == "" || !keendnscloud.ValidInterface(iface) || seen[iface] {
				continue
			}
			seen[iface] = true
			out = append(out, api.KeenDNSCloudCandidate{Iface: iface, Label: e.Name, Up: usable(iface)})
		}
	}
	var extra []api.KeenDNSCloudCandidate
	for _, i := range netIfaces {
		if seen[i.Name] || !keendnscloud.ValidInterface(i.Name) || !(strings.HasPrefix(i.Name, "tunvless") || strings.HasPrefix(i.Name, "t2s")) {
			continue
		}
		label := "sing-box · " + i.Name
		if strings.HasPrefix(i.Name, "tunvless") {
			label = "AWGM Route · " + i.Name
		}
		extra = append(extra, api.KeenDNSCloudCandidate{Iface: i.Name, Label: label, Up: usable(i.Name)})
	}
	sort.Slice(extra, func(x, y int) bool { return extra[x].Iface < extra[y].Iface })
	return append(out, extra...)
}

// downloadTunnelIfaces — туннели ядра для «Служебных загрузок» (F997):
// загрузке нужен только интерфейс, выход sing-box не нужен.
func (a *app) downloadTunnelIfaces(ctx context.Context) []downloader.Outbound {
	cands := a.keendnsCloudCandidates(ctx)
	out := make([]downloader.Outbound, 0, len(cands))
	for _, c := range cands {
		out = append(out, downloader.Outbound{Tag: c.Iface, Kind: downloader.KindIface, Label: c.Label, Detail: c.Iface})
	}
	return out
}
