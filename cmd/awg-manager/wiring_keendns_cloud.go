package main

import (
	"bytes"
	"context"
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
	m := keendnscloud.New(keendnscloud.Deps{
		Run: func(ctx context.Context, stdin, name string, args ...string) error {
			opts := exec.Options{Timeout: 10 * time.Second}
			if stdin != "" {
				opts.Stdin = bytes.NewBufferString(stdin)
			}
			_, err := exec.RunWithOptions(ctx, name, args, opts)
			return err
		},
		Relays: func(ctx context.Context) ([]netip.Addr, []string, error) {
			if a.ndmsQueries == nil || a.ndmsQueries.KeenDNS == nil {
				return nil, nil, nil
			}
			info, err := a.ndmsQueries.KeenDNS.Get(ctx)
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
		},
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
		Usable: func(name string) bool {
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
		},
		HookPath: hook,
		Warn: func(msg string) {
			if a.bootLog != nil {
				a.bootLog.Warn("keendns-cloud", "", msg)
			}
		},
	})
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
		if st, err := a.settingsStore.Get(); err == nil && st.KeenDNSCloud != nil {
			if err := m.Apply(a.shutdownCtx, keendnscloud.Config{Enabled: st.KeenDNSCloud.Enabled, Interface: st.KeenDNSCloud.Interface}); err != nil && a.bootLog != nil {
				a.bootLog.Warn("keendns-cloud", "", "не применено: "+err.Error())
			}
		}
		m.Run(a.shutdownCtx)
	}()
}

// keendnsCloudCandidates — туннели ядра, через которые можно пустить облако
// (и служебные загрузки — downloadTunnelIfaces): туннели панели и системные
// WireGuard из каталога маршрутизации, туннели AWGM Route (tunvlessN) и ProxyN
// sing-box (t2sN).
func (a *app) keendnsCloudCandidates(ctx context.Context) []api.KeenDNSCloudCandidate {
	up := func(name string) bool {
		i, err := net.InterfaceByName(name)
		return err == nil && i.Flags&net.FlagUp != 0
	}
	var out []api.KeenDNSCloudCandidate
	seen := map[string]bool{}
	if a.catalog != nil {
		for _, e := range a.catalog.ListAll(ctx) {
			if (e.Type != "managed" && e.Type != "system") || e.Server || e.Iface == "" || seen[e.Iface] {
				continue
			}
			seen[e.Iface] = true
			out = append(out, api.KeenDNSCloudCandidate{Iface: e.Iface, Label: e.Name, Up: up(e.Iface)})
		}
	}
	ifaces, _ := net.Interfaces()
	var extra []api.KeenDNSCloudCandidate
	for _, i := range ifaces {
		if seen[i.Name] || !(strings.HasPrefix(i.Name, "tunvless") || strings.HasPrefix(i.Name, "t2s")) {
			continue
		}
		label := "sing-box · " + i.Name
		if strings.HasPrefix(i.Name, "tunvless") {
			label = "AWGM Route · " + i.Name
		}
		extra = append(extra, api.KeenDNSCloudCandidate{Iface: i.Name, Label: label, Up: i.Flags&net.FlagUp != 0})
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
