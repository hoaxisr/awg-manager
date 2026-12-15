package warpscout

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// MasqueNDMSDeleter — минимальный контракт удаления NDMS-записи OpkgTunN,
// достаточный для уборки при удалении пакета (opkg remove).
type MasqueNDMSDeleter interface {
	DeleteNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error
}

// MasqueCleaner выполняет полную уборку ресурсов WARP MASQUE при удалении пакета:
// останавливает процессы usque, снимает NDMS-записи OpkgTunN (включая нечитаемые),
// удаляет каталог runtime-конфигов и скачанный по требованию бинарник /opt/sbin/usque.
type MasqueCleaner struct {
	dataDir          string
	store            *Store
	ndms             MasqueNDMSDeleter
	usqueInstallPath string

	// Хуки для юнит-тестов.
	findOrphansFn func(iface, cfgPath, runtimeDir string) []int
	verifyPIDFn   func(pid int, iface, cfgPath string) bool
	killPIDsFn    func(ctx context.Context, pids []int)
}

// NewMasqueCleaner собирает уборщик WARP MASQUE для cleanup.Service.
func NewMasqueCleaner(dataDir string, store *Store, ndms MasqueNDMSDeleter, usqueInstallPath string) *MasqueCleaner {
	if usqueInstallPath == "" {
		usqueInstallPath = UsqueDefaultInstallPath
	}
	return &MasqueCleaner{
		dataDir:          dataDir,
		store:            store,
		ndms:             ndms,
		usqueInstallPath: usqueInstallPath,
		findOrphansFn:    findOrphanUsquePIDs,
		verifyPIDFn:      verifyUsquePID,
		killPIDsFn: func(ctx context.Context, pids []int) {
			killOrphanPIDs(ctx, pids, masqueStopGrace)
		},
	}
}

// Cleanup останавливает все процессы usque модуля, снимает NDMS-записи OpkgTunN,
// удаляет runtime-файлы и скачанный бинарник usque (best-effort, ошибки агрегируются).
func (c *MasqueCleaner) Cleanup(ctx context.Context) error {
	if c == nil {
		return nil
	}
	var errs []error
	runtimeDir := ""
	if c.dataDir != "" {
		runtimeDir = filepath.Join(c.dataDir, "run", "usque")
	}

	var tunnels []MasqueTunnel
	if c.store != nil {
		tunnels = c.store.MasqueTunnels()
	}

	// 1. Останавливаем процессы usque (по PID-файлам и по скану /proc для всех наших интерфейсов/runtimeDir).
	var pids []int
	for _, t := range tunnels {
		cfgPath := ""
		if runtimeDir != "" {
			safe := safeMasqueID(t.ID)
			cfgPath = filepath.Join(runtimeDir, safe+".json")
			pidPath := filepath.Join(runtimeDir, safe+".pid")
			if pid := readPIDFile(pidPath); pid > 0 && c.verifyPIDFn != nil && c.verifyPIDFn(pid, t.Iface, cfgPath) {
				pids = append(pids, pid)
			}
		}
		if c.findOrphansFn != nil && (t.Iface != "" || cfgPath != "") {
			pids = append(pids, c.findOrphansFn(t.Iface, cfgPath, "")...)
		}
	}
	if c.findOrphansFn != nil && runtimeDir != "" {
		pids = append(pids, c.findOrphansFn("", "", runtimeDir)...)
	}
	if len(pids) > 0 && c.killPIDsFn != nil {
		c.killPIDsFn(ctx, pids)
	}

	// 2. Снимаем NDMS-записи OpkgTunN (включая нечитаемые туннели — их NDMSName/NDMSDesc в открытом виде)
	// и удаляем очищенные записи из warpscout.json, чтобы при повторной установке пакета они не
	// оставались «призраками» без удалённого /opt/sbin/usque. При ошибке DeleteNDMS запись
	// оставляем в сторе для повторной попытки --cleanup.
	for i := range tunnels {
		t := &tunnels[i]
		ndmsName := strings.TrimSpace(t.NDMSName)
		if ndmsName != "" {
			if c.ndms == nil {
				continue
			}
			if err := c.ndms.DeleteNDMS(ctx, ndmsName, masqueNDMSDesc(t), ""); err != nil {
				errs = append(errs, fmt.Errorf("delete NDMS %s (%s): %w", ndmsName, t.Name, err))
				continue
			}
		}
		if c.store != nil {
			if err := c.store.DeleteMasqueTunnel(t.ID); err != nil {
				errs = append(errs, fmt.Errorf("delete masque tunnel %s from store: %w", t.ID, err))
			}
		}
	}

	// 3. Удаляем каталог runtime-конфигов/PID-файлов и скачанный по требованию бинарник usque.
	if runtimeDir != "" {
		if err := os.RemoveAll(runtimeDir); err != nil && !errors.Is(err, os.ErrNotExist) {
			errs = append(errs, fmt.Errorf("remove usque runtime dir: %w", err))
		}
	}
	if c.usqueInstallPath != "" {
		if err := os.Remove(c.usqueInstallPath); err != nil && !errors.Is(err, os.ErrNotExist) {
			errs = append(errs, fmt.Errorf("remove usque binary %s: %w", c.usqueInstallPath, err))
		}
	}
	return errors.Join(errs...)
}
