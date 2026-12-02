package fircpkg

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
)

// opTimeout — сколько даётся операции с пакетом целиком.
const opTimeout = 10 * time.Minute

// ErrFircActive — удаление пакета при включённом AWGM Route.
var ErrFircActive = errors.New("Сначала остановите AWGM Route.") //nolint:staticcheck // ST1005: текст уходит в интерфейс как есть

// Opkg — менеджер пакетов Entware.
type Opkg interface {
	Update(ctx context.Context) error
	Install(ctx context.Context, target string) error // имя или путь к .ipk
	Upgrade(ctx context.Context, name string) error
	Remove(ctx context.Context, name string) error
	// Download качает пакет в dir, не ставя его; отдаёт путь и версию файла.
	Download(ctx context.Context, name, dir string) (path, version string, err error)
}

// OpStatus — ход операции с пакетом (карточка «Компоненты»).
type OpStatus struct {
	Busy     bool    `json:"busy"`
	Action   string  `json:"busyAction"`
	Progress float64 `json:"progress"`
	Error    string  `json:"error,omitempty"`
}

// Manager ставит, обновляет и удаляет пакет firc. Операции асинхронные и идут
// под общим локом Engine: пока идёт одна, другие и включение отвечают ErrBusy.
type Manager struct {
	e            *Engine
	det          *Detector
	d            Daemon
	o            Opkg
	conf         string
	markWebUIOff func(bool) error
	onFinished   func()

	mu sync.Mutex
	st OpStatus
}

// NewManager: confPath — firc.conf пакета; markWebUIOff пишет в settings.json
// отметку «веб-интерфейс выключила панель»; onFinished зовётся после каждой
// операции с любым исходом.
func NewManager(e *Engine, det *Detector, d Daemon, o Opkg, confPath string, markWebUIOff func(bool) error, onFinished func()) *Manager {
	return &Manager{e: e, det: det, d: d, o: o, conf: confPath, markWebUIOff: markWebUIOff, onFinished: onFinished}
}

// Status — ход текущей или итог последней операции.
func (m *Manager) Status() OpStatus {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.st
}

func (m *Manager) setProgress(p float64) {
	m.mu.Lock()
	m.st.Progress = p
	m.mu.Unlock()
}

// need — состояние пакета одно из allowed.
func (m *Manager) need(allowed ...State) (Info, error) {
	info, err := m.det.Detect()
	if err != nil {
		return Info{}, err
	}
	for _, s := range allowed {
		if info.State == s {
			return info, nil
		}
	}
	return Info{}, ErrNotReady{Info: info}
}

// needPackage — пакет firc стоит (ready или старой версии).
func (m *Manager) needPackage() error {
	info, err := m.need(StateReady, StateUnsupported)
	if err == nil && info.Version == "" {
		return ErrNotReady{Info: info} // fircd без пакета
	}
	return err
}

// StartInstall ставит пакет firc из репозитория.
func (m *Manager) StartInstall() error {
	return m.start("install", func(context.Context) error {
		_, err := m.need(StateAbsent)
		return err
	}, m.install)
}

// StartUpgrade обновляет пакет firc.
func (m *Manager) StartUpgrade() error {
	return m.start("upgrade", func(context.Context) error { return m.needPackage() }, m.upgrade)
}

// StartUninstall снимает пакет firc; при включённом AWGM Route — ErrFircActive.
func (m *Manager) StartUninstall() error {
	return m.start("uninstall", func(ctx context.Context) error {
		if err := m.needPackage(); err != nil {
			return err
		}
		if m.e.Selected(ctx) {
			return ErrFircActive
		}
		return nil
	}, m.uninstall)
}

// start берёт лок и проверяет check синхронно, run идёт в фоне. Лок
// отпускается до onFinished: подписчик может сразу начать следующую.
func (m *Manager) start(action string, check, run func(context.Context) error) error {
	unlock, ok := m.e.TryLock()
	if !ok {
		return ErrBusy
	}
	if err := check(context.Background()); err != nil {
		unlock()
		return err
	}
	m.mu.Lock()
	m.st = OpStatus{Busy: true, Action: action}
	m.mu.Unlock()
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), opTimeout)
		err := run(ctx)
		cancel()
		m.mu.Lock()
		m.st.Busy, m.st.Action = false, ""
		if err != nil {
			m.st.Error = err.Error()
		} else {
			m.st.Progress = 1
		}
		m.mu.Unlock()
		unlock()
		if m.onFinished != nil {
			m.onFinished()
		}
	}()
	return nil
}

// install: метка — до opkg, чтобы postinst не поднял демон вопреки панели.
// Без firc.conf пакет ставится с меткой, веб-интерфейс выключается в файле
// пакета и только потом, если AWGM Route включён, демон запускается: интерфейс
// не слушает ни секунды (п. 6.3 спеки).
func (m *Manager) install(ctx context.Context) error {
	_, err := os.Stat(m.conf)
	fresh := errors.Is(err, os.ErrNotExist)
	if err != nil && !fresh {
		return err
	}
	selected := m.e.Selected(ctx)
	if err := m.d.SetAutostart(selected && !fresh); err != nil {
		return err
	}
	m.setProgress(.1)
	// Провал не отменяет установку: зависимости могут уже стоять (F933).
	updErr := m.o.Update(ctx)
	m.setProgress(.5)
	if err := m.o.Install(ctx, PackageName); err != nil {
		return errors.Join(err, updErr)
	}
	m.setProgress(.85)
	if err := m.checkInstalled(ctx); err != nil {
		return err
	}
	if fresh {
		// Отметка — первой: при сбое правки ниже она лишь заставит панель при
		// своём удалении «включить» и так включённый интерфейс; обратный
		// порядок оставил бы выключенный интерфейс без отметки.
		if err := m.markWebUIOff(true); err != nil {
			return err
		}
		if err := SetWebUIEnabled(m.conf, false); err != nil {
			return err
		}
	}
	return m.startIfSelected(ctx, selected)
}

// upgrade: prerm пакета останавливает демон, postinst запускает, если нет метки.
func (m *Manager) upgrade(ctx context.Context) error {
	selected := m.e.Selected(ctx)
	if err := m.d.SetAutostart(selected); err != nil {
		return err
	}
	m.setProgress(.1)
	updErr := m.o.Update(ctx)
	m.setProgress(.5)
	if err := m.o.Upgrade(ctx, PackageName); err != nil {
		return errors.Join(err, updErr)
	}
	m.setProgress(.85)
	if err := m.checkInstalled(ctx); err != nil {
		return err
	}
	return m.startIfSelected(ctx, selected)
}

// uninstall: конфиги остаются, метку снимает prerm пакета.
func (m *Manager) uninstall(ctx context.Context) error {
	return m.o.Remove(ctx, PackageName)
}

// checkInstalled — после opkg пакет в ready; иначе (старая версия) демон
// останавливается и ставится метка.
func (m *Manager) checkInstalled(ctx context.Context) error {
	info, err := m.det.Detect()
	if err != nil {
		return err
	}
	if info.State == StateReady {
		return nil
	}
	return errors.Join(ErrNotReady{Info: info}, m.d.Stop(ctx), m.d.SetAutostart(false))
}

func (m *Manager) startIfSelected(ctx context.Context, selected bool) error {
	if !selected || m.d.Running(ctx) {
		return nil
	}
	return m.d.Start(ctx)
}

// opkgCLI — Opkg на opkg Entware.
type opkgCLI struct {
	root, bin string
	run       Runner
}

// NewOpkg — Opkg через бинарь opkg bin. run и корень root ("" — сам роутер)
// нужны запасному пути Download: opkg info и wget по фидам из opkg.conf.
func NewOpkg(root, bin string, run Runner) Opkg {
	return opkgCLI{root: root, bin: bin, run: run}
}

func opkgErr(what, out string, err error) error {
	if err == nil {
		return nil
	}
	return fmt.Errorf("opkg %s: %w: %.2048s", what, err, out)
}

func (o opkgCLI) Update(ctx context.Context) error { return opkg.Update(ctx, o.bin) }

func (o opkgCLI) Install(ctx context.Context, target string) error {
	out, err := opkg.Install(ctx, o.bin, target)
	return opkgErr("install "+target, out, err)
}

func (o opkgCLI) Upgrade(ctx context.Context, name string) error {
	out, err := opkg.Upgrade(ctx, o.bin, name)
	return opkgErr("upgrade "+name, out, err)
}

func (o opkgCLI) Remove(ctx context.Context, name string) error {
	out, err := opkg.Remove(ctx, o.bin, name)
	return opkgErr("remove "+name, out, err)
}

// Download — opkg download; если не вышло (команды может не быть в сборке
// opkg), файл берётся из фидов по Filename из opkg info.
func (o opkgCLI) Download(ctx context.Context, name, dir string) (string, string, error) {
	path, err := opkg.Download(ctx, o.bin, name, dir)
	if err == nil {
		v, verr := versionFromFilename(name, filepath.Base(path))
		return path, v, verr
	}
	path, v, ferr := o.downloadByFilename(ctx, name, dir)
	if ferr != nil {
		return "", "", errors.Join(err, ferr)
	}
	return path, v, nil
}

// versionFromFilename — версия из имени <name>_<версия>_<арх>.ipk.
func versionFromFilename(name, file string) (string, error) {
	rest, ok := strings.CutPrefix(file, name+"_")
	rest, ok2 := strings.CutSuffix(rest, ".ipk")
	i := strings.LastIndexByte(rest, '_')
	if !ok || !ok2 || i <= 0 {
		return "", fmt.Errorf("версия пакета из имени файла %q не читается", file)
	}
	return rest[:i], nil
}

func (o opkgCLI) downloadByFilename(ctx context.Context, name, dir string) (string, string, error) {
	out, err := o.run(ctx, o.bin, "info", name)
	if err != nil {
		return "", "", fmt.Errorf("opkg info %s: %w: %.512s", name, err, out)
	}
	file, version := newestRecord(string(out), name)
	// Имя файла приходит из фида: путь в нём вывел бы запись из dir.
	if file == "" || filepath.Base(file) != file || !strings.HasPrefix(file, name+"_") || !strings.HasSuffix(file, ".ipk") {
		return "", "", fmt.Errorf("opkg info %s: нет годного Filename (%q)", name, file)
	}
	feeds, err := o.feeds()
	if err != nil {
		return "", "", err
	}
	if len(feeds) == 0 {
		return "", "", errors.New("в opkg.conf нет фидов")
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", "", err
	}
	dst := filepath.Join(dir, file)
	var errs []error
	for _, feed := range feeds {
		url := strings.TrimRight(feed, "/") + "/" + file
		out, err := o.run(ctx, "wget", "-q", "-O", dst, url)
		if err == nil {
			return dst, version, nil
		}
		_ = os.Remove(dst)
		errs = append(errs, fmt.Errorf("%s: %w: %.256s", url, err, out))
	}
	return "", "", errors.Join(errs...)
}

// newestRecord — Filename и Version самой новой записи пакета в выводе opkg info.
func newestRecord(info, name string) (file, version string) {
	for _, block := range strings.Split(strings.ReplaceAll(info, "\r\n", "\n"), "\n\n") {
		fields := map[string]string{}
		for _, line := range strings.Split(block, "\n") {
			if k, v, ok := strings.Cut(line, ":"); ok {
				fields[k] = strings.TrimSpace(v)
			}
		}
		if fields["Package"] != name || fields["Filename"] == "" {
			continue
		}
		if file == "" || compareVersions(fields["Version"], version) > 0 {
			file, version = fields["Filename"], fields["Version"]
		}
	}
	return file, version
}

// feeds — адреса фидов из /opt/etc/opkg.conf и /opt/etc/opkg/*.conf по порядку.
func (o opkgCLI) feeds() ([]string, error) {
	files, err := filepath.Glob(filepath.Join(o.root, "/opt/etc/opkg/*.conf"))
	if err != nil {
		return nil, err
	}
	files = append([]string{filepath.Join(o.root, "/opt/etc/opkg.conf")}, files...)
	var feeds []string
	for _, f := range files {
		raw, err := os.ReadFile(f)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil {
			return nil, err
		}
		for _, line := range strings.Split(string(raw), "\n") {
			if fs := strings.Fields(line); len(fs) >= 3 && (fs[0] == "src" || fs[0] == "src/gz") {
				feeds = append(feeds, fs[2])
			}
		}
	}
	return feeds, nil
}
