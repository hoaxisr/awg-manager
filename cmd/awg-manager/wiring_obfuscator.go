package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/childproc"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/obfuscator/install"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/appver"
	"github.com/hoaxisr/awg-manager/internal/sys/kmod"
	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
)

// obfBinaryDownloader — install.Downloader поверх общего загрузчика.
type obfBinaryDownloader struct{ svc *downloader.Service }

func (d obfBinaryDownloader) DownloadFile(ctx context.Context, url, destPath string, maxBytes int64) error {
	return d.DownloadPinned(ctx, url, destPath, "", 0, maxBytes)
}

func (d obfBinaryDownloader) DownloadPinned(ctx context.Context, url, destPath, sha string, size, maxBytes int64) error {
	if d.svc == nil {
		return fmt.Errorf("загрузчик не подключён")
	}
	var resume *downloader.ResumePolicy
	timeout := 5 * time.Minute
	if sha != "" {
		resume = &downloader.ResumePolicy{ExpectedSHA256: sha, ExpectedSize: size}
		timeout = downloader.ArtifactTimeout
	}
	_, err := d.svc.DownloadFile(ctx, downloader.FileRequest{
		Resume: resume,
		Request: downloader.Request{
			Purpose: "obfuscator-binary", UserAgent: appver.UA(),
			URL: url, Timeout: timeout,
		},
		DestPath: destPath, TempPath: destPath,
		MaxFileBytes: maxBytes, Mode: 0o644, Atomic: false,
	})
	var mismatch *downloader.ChecksumError
	if errors.As(err, &mismatch) {
		return &childproc.ChecksumError{Got: mismatch.Got, Want: mismatch.Want}
	}
	return err
}

// wireObfuscator собирает релей wg-obfuscator (процессный и kernel) и вешает
// его на NativeWG-оператор.
func (a *app) wireObfuscator() {
	obfLog := logging.NewScopedLogger(a.loggingService, logging.GroupTunnel, logging.SubOps)
	installSvc := install.New(install.Deps{
		Arch:       detectArch(),
		Downloader: obfBinaryDownloader{svc: a.downloadSvc},
		Warn:       func(msg string) { obfLog.Warn("install", "obfuscator", msg) },
		Info:       func(msg string) { obfLog.Info("install", "obfuscator", msg) },
		// Гейт удаления: бинарь держат туннели с этой разновидностью релея,
		// включая выключенные.
		InstanceCount: func(subsystem string) (int, error) {
			tuns, err := a.awgStore.List()
			if err != nil {
				return 0, err
			}
			flavor := strings.TrimPrefix(subsystem, "obf-")
			n := 0
			for i := range tuns {
				if tuns[i].Obfuscator != nil && tuns[i].Obfuscator.Flavor == flavor {
					n++
				}
			}
			return n, nil
		},
	})
	installHandler := api.NewObfuscatorInstallHandler(installSvc)
	installHandler.SetEventBus(a.eventBus)
	a.srv.SetObfuscatorInstallHandler(installHandler)
	// Релей wg-obfuscator: один процесс на туннель, бинарь докачивается
	// установщиком.
	obfRunner := obfuscator.NewRunner(obfuscator.RunnerDeps{
		BinaryFor: func(ctx context.Context, flavor string) (string, error) {
			return installSvc.EnsureInstalled(ctx, "obf-"+flavor)
		},
		Log: obfLog,
	})
	// Kernel-релей awgm_relay.ko для Phobos (спека §4). Старт демона до
	// первого Start: сторож → сверка версии модуля → уборка сирот.
	relayKmod := nwg.NewRelayKmod(a.loggingService, obfuscator.Arm, obfuscator.DisarmAfter)
	lastOops := a.settingsStore.ObfuscatorKmodOopsHash()
	reason, hash := obfuscator.WatchdogCheck(lastOops)
	applyObfWatchdog(reason, hash, lastOops, a.settingsStore.TripObfuscatorKmod,
		a.settingsStore.SetObfuscatorKmodOopsHash, &a.obfKmodTripped, obfLog)
	relayKmod.ReconcileVersion(context.Background())
	kernelRelay := obfuscator.NewKernelRunner(obfuscator.KernelDeps{
		Ensure: relayKmod.Ensure, ProcWrite: func(p string, b []byte) error { return os.WriteFile(p, b, 0) },
		ProcRead: kmod.ReadProc, Log: obfLog,
	})
	useKernel := obfUseKernel(a.settingsStore.IsObfuscatorRelayProcess, relayKmod.Available, &a.obfKmodTripped)
	a.obfDispatcher = obfuscator.NewDispatcher(obfRunner, kernelRelay, useKernel, obfLog)
	a.nwgOp.SetObfuscator(a.obfDispatcher)
	// Два туннеля могут смотреть на один IP сервера: host-route до него общий,
	// и Stop одного не имеет права обрубить второй.
	routeHolders := func(excludeID, ip string) netutil.RouteHolders {
		list, err := a.awgStore.List()
		if err != nil {
			return netutil.RouteHolders{}
		}
		return hostRouteHolders(list, excludeID, ip)
	}
	a.nwgOp.SetObfuscatorRouteSharing(routeHolders)
	// На OS4 endpoint-маршрутами оператор не управляет — там подключать нечего.
	if os5, ok := a.operator.(*ops.OperatorOS5Impl); ok {
		os5.SetEndpointRouteSharing(routeHolders)
	}
	// Усыновить релеи живых включённых туннелей, сирот погасить.
	keep := func(id string) bool {
		t, err := a.awgStore.Get(id)
		return err == nil && t != nil && t.Obfuscator != nil && t.Enabled
	}
	if adopted := obfRunner.AdoptAll(keep); len(adopted) > 0 {
		obfLog.Info("obfuscator", "", "усыновлены процессы: "+strings.Join(adopted, ", "))
	}
	// Слоты awgm_relay — по тому же критерию, но ключ слота — локальный порт.
	keepPort := func(port int) bool {
		list, err := a.awgStore.List()
		if err != nil {
			return true // не знаем — не трогаем
		}
		for i := range list {
			t := &list[i]
			if t.Enabled && t.Obfuscator != nil && t.Obfuscator.LocalPort == port {
				return true
			}
		}
		return false
	}
	if removed := kernelRelay.Sweep(keepPort); len(removed) > 0 {
		obfLog.Info("obfuscator", "", fmt.Sprintf("сняты сироты awgm_relay: %v", removed))
	}
}

// hostRouteHolders — включённые туннели, кроме excludeID, с тем же IP сервера.
func hostRouteHolders(list []storage.AWGTunnel, excludeID, ip string) netutil.RouteHolders {
	var h netutil.RouteHolders
	if ip == "" {
		return h
	}
	for i := range list {
		t := &list[i]
		if t.ID == excludeID || !t.Enabled || t.ResolvedEndpointIP != ip {
			continue
		}
		h.Any = true
		switch {
		case t.Backend == "" || t.Backend == "kernel":
			h.Kernel = true
		case t.Obfuscator != nil:
			h.Obfuscated = true
		}
	}
	return h
}

func (d obfBinaryDownloader) DiscardPartial(path string) error {
	if err := downloader.DiscardStale(path, "obfuscator-binary", "", 0); err != nil {
		return err
	}
	if err := os.Remove(path); err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	return nil
}

func (d obfBinaryDownloader) HasRemainder(path string) bool {
	return downloader.HasRemainder(path, "obfuscator-binary")
}
