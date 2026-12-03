package main

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/childproc"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// cleanRemovedIntegrations — боевая проводка чистки: пути прошивки и NDMS.
// Зовётся после setupNDMS (RCI уже отвечает) и до оркестратора.
func (a *app) cleanRemovedIntegrations(ctx context.Context) {
	cleanRemovedIntegrationsIn(ctx, removedIntegrationDeps{
		dataDir:     a.dataDir,
		binDir:      "/opt/bin",
		runDir:      "/tmp/awgm",
		hookPath:    "/opt/etc/ndm/netfilter.d/61-awgm-wdtt-forward.sh",
		tunnels:     a.awgStore,
		listIfaces:  a.ndmsQueries.Interfaces.List,
		deleteIface: confirmingOpkgTun{a.ndmsCommands.Interfaces, a.ndmsQueries.Interfaces}.DeleteOpkgTun,
		warn:        func(step, msg string) { a.bootLog.Warn("legacy-cleanup", step, msg) },
	})
}

// removedIntegrationDeps — всё, что нужно чистке остатков удалённой интеграции.
// Пути — поля, чтобы тест работал на временных каталогах.
type removedIntegrationDeps struct {
	dataDir  string // каталог данных awg-manager
	binDir   string // /opt/bin
	runDir   string // /tmp/awgm
	hookPath string // netfilter.d-хук интеграции

	tunnels *storage.AWGTunnelStore

	// NDMS: список интерфейсов и снос записи OpkgTun по имени.
	listIfaces  func(ctx context.Context) ([]ndms.Interface, error)
	deleteIface func(ctx context.Context, name string) error

	warn func(step, msg string)
}

// cleanRemovedIntegrationsIn — удалённая интеграция, чистим остатки.
//
// Интеграции WDTT и FreeTurn вынесены из awg-manager; у тех, кто обновился
// с версии, где они были, на диске, в процессах и в NDMS остаётся их след.
// Функция снимает его целиком (потеря данных согласована владельцем):
//   - записи туннелей backend=wdtt-raw (через AWGTunnelStore);
//   - файлы состояния (proxy-instances.json, wdtt.json, freeturn.json, версии,
//     каталоги wdtt/ и freeturn/, pid-файлы), бинарники, runtime-каталог, хук;
//   - процессы wdtt-*/freeturn-* — по argv0 из /proc;
//   - записи NDMS OpkgTun с описанием «AWGM WDTT…».
//
// Идемпотентна: на чистой системе ничего не находит. Ошибки только
// журналируются — запуск демона они не останавливают.
func cleanRemovedIntegrationsIn(ctx context.Context, d removedIntegrationDeps) {
	binaries := []string{"wdtt-client", "wdtt-server", "freeturn-client", "freeturn-server"}

	// Записи туннелей — до всего остального: оркестратор и мониторинг
	// читают стор позже и не должны увидеть backend, которого больше нет.
	if d.tunnels != nil {
		list, err := d.tunnels.List()
		if err != nil {
			d.warn("tunnels", err.Error())
		}
		for _, t := range list {
			if t.Backend != "wdtt-raw" {
				continue
			}
			if err := d.tunnels.Delete(t.ID); err != nil {
				d.warn("tunnel "+t.ID, err.Error())
			}
		}
	}

	killProcessesByName(binaries, d.warn)

	var files []string
	for _, b := range binaries {
		files = append(files, filepath.Join(d.binDir, b))
	}
	for _, n := range []string{"proxy-instances.json", "wdtt.json", "freeturn.json", "wdtt-version.json", "freeturn-version.json"} {
		files = append(files, filepath.Join(d.dataDir, n))
	}
	files = append(files, d.hookPath)
	for _, p := range []string{"wdtt-*.pid", "freeturn-*.pid"} {
		m, _ := filepath.Glob(filepath.Join(d.dataDir, "run", p))
		files = append(files, m...)
	}
	for _, f := range files {
		if err := os.Remove(f); err != nil && !os.IsNotExist(err) {
			d.warn("remove "+f, err.Error())
		}
	}
	for _, dir := range []string{d.runDir, filepath.Join(d.dataDir, "wdtt"), filepath.Join(d.dataDir, "freeturn")} {
		if err := os.RemoveAll(dir); err != nil {
			d.warn("remove "+dir, err.Error())
		}
	}

	if d.listIfaces == nil {
		return
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	ifaces, err := d.listIfaces(ctx)
	if err != nil {
		d.warn("ndms list", err.Error())
		return
	}
	for _, i := range ifaces {
		if !strings.HasPrefix(i.ID, "OpkgTun") || !strings.HasPrefix(i.Description, "AWGM WDTT") {
			continue
		}
		if err := d.deleteIface(ctx, i.ID); err != nil {
			d.warn("ndms delete "+i.ID, err.Error())
		}
	}
}

// killProcessesByName гасит процессы, у которых basename argv0 — одно из имён:
// SIGTERM группе, до 3 с ожидания, затем SIGKILL. Сверка по /proc/<pid>/cmdline
// (childproc.MatchesAnyBinary, fail-closed) — чужой процесс не заденет.
func killProcessesByName(names []string, warn func(step, msg string)) {
	entries, err := os.ReadDir("/proc")
	if err != nil {
		warn("proc", err.Error())
		return
	}
	var pids []int
	for _, e := range entries {
		pid, err := strconv.Atoi(e.Name())
		if err != nil || !childproc.MatchesAnyBinary(pid, names...) {
			continue
		}
		pids = append(pids, pid)
		if err := childproc.TerminateGroup(pid); err != nil {
			warn("terminate "+e.Name(), err.Error())
		}
	}
	for deadline := time.Now().Add(3 * time.Second); time.Now().Before(deadline); time.Sleep(50 * time.Millisecond) {
		alive := false
		for _, pid := range pids {
			alive = alive || childproc.MatchesAnyBinary(pid, names...)
		}
		if !alive {
			return
		}
	}
	for _, pid := range pids {
		if childproc.MatchesAnyBinary(pid, names...) {
			if err := childproc.KillGroup(pid); err != nil {
				warn("kill "+strconv.Itoa(pid), err.Error())
			}
		}
	}
}
