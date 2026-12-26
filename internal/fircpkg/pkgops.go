package fircpkg

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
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
	Remove(ctx context.Context, name string) error
	// Download качает пакет в dir, не ставя его; отдаёт путь и версию файла.
	Download(ctx context.Context, name, dir string) (path, version string, err error)
	// Available — самая новая версия пакета в фидах, ничего не качая.
	Available(ctx context.Context, name string) (version string, err error)
}

// OpStatus — ход операции с пакетом (карточка «Компоненты»).
type OpStatus struct {
	Busy     bool    `json:"busy"`
	Action   string  `json:"busyAction"`
	Progress float64 `json:"progress"`
	Error    string  `json:"error,omitempty"`
	// ErrorCode — код отказа, у которого есть перевод; пусто — показать Error.
	ErrorCode string `json:"errorCode,omitempty" example:"UPDATE_NO_CHECKSUM"`
}

// Manager ставит, обновляет и удаляет пакет firc. Операции асинхронные и идут
// под общим локом Engine: пока идёт одна, другие и включение отвечают ErrBusy.
type Manager struct {
	e            *Engine
	det          *Detector
	d            Daemon
	o            Opkg
	fetch        func(context.Context) (string, error) // ipk из канала панели — для «Обновить»
	conf         string
	markWebUIOff func(bool) error
	onFinished   func()
	onProgress   func()
	warn         func(action, msg string) // SetWarn
	now          func() time.Time
	// SetMigrationHooks: отказ снятия при незаконченном переезде и сброс после.
	migrationUnfinished func() bool
	afterUninstall      func() error

	mu sync.Mutex
	st OpStatus
	// Последняя ушедшая подсказка хода: время и доля.
	pubAt time.Time
	pubP  float64
}

// Подсказка хода — не чаще progressEvery, кроме шага от progressStep.
const (
	progressEvery = time.Second
	progressStep  = 0.1
)

// NewManager: confPath — firc.conf пакета; markWebUIOff пишет в settings.json
// отметку «веб-интерфейс выключила панель»; onFinished зовётся после каждой
// операции с любым исходом.
func NewManager(e *Engine, det *Detector, d Daemon, o Opkg, confPath string, markWebUIOff func(bool) error, onFinished func(), fetch func(context.Context) (string, error)) *Manager {
	return &Manager{e: e, det: det, d: d, o: o, conf: confPath, markWebUIOff: markWebUIOff, onFinished: onFinished, fetch: fetch, now: time.Now}
}

// SetWarn — журнал приложения для провалов и отказов операций пакета:
// status.op.error держит только последний итог.
func (m *Manager) SetWarn(fn func(action, msg string)) { m.warn = fn }

func (m *Manager) logWarn(action, msg string) {
	if m.warn != nil {
		m.warn(action, msg)
	}
}

// SetOnProgress — подсказка при смене хода операции, с прореживанием: вкладка
// видит ход без опроса.
func (m *Manager) SetOnProgress(fn func()) { m.onProgress = fn }

// Status — ход текущей или итог последней операции.
func (m *Manager) Status() OpStatus {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.st
}

func (m *Manager) setProgress(p float64) {
	m.mu.Lock()
	m.st.Progress = p
	now := m.now()
	pub := m.onProgress != nil && (now.Sub(m.pubAt) >= progressEvery || p-m.pubP >= progressStep)
	if pub {
		m.pubAt, m.pubP = now, p
	}
	m.mu.Unlock()
	if pub {
		m.onProgress()
	}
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
		// Не Selected: тот считает нечитаемые настройки «выключено», а удалять
		// при неизвестном движке нельзя.
		engine, err := m.e.currentEngine(ctx)
		if err != nil {
			return err
		}
		if engine == "firc" {
			return ErrFircActive
		}
		if m.migrationUnfinished != nil && m.migrationUnfinished() {
			return ErrMigrationUnfinished
		}
		return nil
	}, m.uninstall)
}

// start берёт лок и проверяет check синхронно, run идёт в фоне. Лок
// отпускается до onFinished: подписчик может сразу начать следующую.
func (m *Manager) start(action string, check, run func(context.Context) error) error {
	unlock, ok := m.e.TryLock()
	if !ok {
		m.logWarn(action, "отказ: "+ErrBusy.Error())
		return ErrBusy
	}
	if err := check(context.Background()); err != nil {
		unlock()
		m.logWarn(action, "отказ: "+err.Error())
		return err
	}
	m.mu.Lock()
	m.st = OpStatus{Busy: true, Action: action}
	m.pubAt, m.pubP = time.Time{}, 0
	m.mu.Unlock()
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), opTimeout)
		err := run(ctx)
		cancel()
		m.mu.Lock()
		m.st.Busy, m.st.Action = false, ""
		if err != nil {
			m.st.Error = err.Error()
			if errors.Is(err, opkg.ErrNoChecksum) {
				m.st.ErrorCode = "UPDATE_NO_CHECKSUM"
			}
		} else {
			m.st.Progress = 1
		}
		m.mu.Unlock()
		unlock()
		if err != nil {
			m.logWarn(action, err.Error())
		}
		if m.onFinished != nil {
			m.onFinished()
		}
	}()
	return nil
}

// repoTooOld — отказ до opkg: в репозитории пакет ниже минимального. Поставить
// его — остановить работающий демон и остаться с версией, которой панель не
// управляет: ни «Запустить», ни «Перезапустить» в unsupported нет.
func repoTooOld(version string) error {
	return fmt.Errorf("в репозитории firc %s, панели нужен %s или новее: ничего не изменено, повторите, когда он появится", version, MinVersion)
}

// install: метка — до opkg install, чтобы postinst не поднял демон вопреки панели.
// Без firc.conf пакет ставится с меткой, веб-интерфейс выключается в файле
// пакета и только потом, если AWGM Route включён, демон запускается: интерфейс
// не слушает ни секунды (п. 6.3 спеки).
func (m *Manager) install(ctx context.Context) error {
	// Поверх файлов, которые mt-c отвергнет, пакет не ставится никогда — и
	// после законченного переезда, когда детектор признаки по файлам уже не
	// видит (восстановленный бэкап). Нечитаемый tunnels.yaml — то же самое.
	files, err := legacyFormat(filepath.Dir(m.conf))
	if err != nil {
		return err
	}
	if len(files) > 0 {
		return fmt.Errorf("файлы прежнего формата, их пакет firc не примет: %s — удалите или исправьте их либо верните конфигурацию из копии переезда", strings.Join(files, ", "))
	}
	_, err = os.Stat(m.conf)
	fresh := errors.Is(err, os.ErrNotExist)
	if err != nil && !fresh {
		return err
	}
	m.setProgress(.1)
	// Провал не отменяет установку: зависимости могут уже стоять (F933).
	updErr := m.o.Update(ctx)
	// Версию не узнать — ставим: старую поймает checkInstalled.
	if v, err := m.o.Available(ctx, PackageName); err == nil && !Supported(v, MinVersion) {
		return errors.Join(repoTooOld(v), updErr)
	}
	selected := m.e.Selected(ctx)
	if err := m.d.SetAutostart(selected && !fresh); err != nil {
		return err
	}
	m.setProgress(.5)
	if err := m.o.Install(ctx, PackageName); err != nil {
		return errors.Join(err, updErr)
	}
	m.setProgress(.85)
	if err := m.checkInstalled(ctx); err != nil {
		// Старая версия стоит, демон остановлен: интерфейс выключается и здесь.
		if fresh {
			err = errors.Join(err, m.webUIOff())
		}
		return err
	}
	if fresh {
		if err := m.webUIOff(); err != nil {
			return err
		}
	}
	return m.startIfSelected(ctx, selected)
}

// webUIOff выключает веб-интерфейс в firc.conf. Отметка — первой: при сбое
// правки она лишь заставит панель при своём удалении «включить» и так
// включённый интерфейс; обратный порядок оставил бы выключенный интерфейс без
// отметки.
func (m *Manager) webUIOff() error {
	if err := m.markWebUIOff(true); err != nil {
		return err
	}
	return SetWebUIEnabled(m.conf, false)
}

// upgrade: prerm пакета останавливает демон, postinst запускает, если нет метки.
// Работавший в unsupported при выбранном sing-box firc (принятие чужого firc
// на старте идёт только в ready) после обновления проходит развилку Startup (п. 6.5), а
// не остаётся выключенным. Скачанный пакет ниже минимального — отказ до метки и
// opkg. Версия после opkg прежняя (он ничего не сделал) — демон и метка остаются
// как были.
func (m *Manager) upgrade(ctx context.Context) error {
	before, err := m.det.Detect()
	if err != nil {
		return err
	}
	selected := m.e.Selected(ctx)
	adopt := before.State == StateUnsupported && !selected && m.d.Running(ctx)
	m.setProgress(.1)
	// Ставим тот файл, версию которого показала проверка (канал панели), а не
	// opkg upgrade по фидам: их содержимое может разойтись с проверкой.
	path, err := m.fetch(ctx)
	if err != nil {
		return err
	}
	defer os.Remove(path)
	version, err := IPKVersion(path)
	if err != nil {
		return err
	}
	if !Supported(version, MinVersion) {
		return repoTooOld(version)
	}
	autostart := m.d.Autostart()
	if err := m.d.SetAutostart(selected); err != nil {
		return err
	}
	m.setProgress(.5)
	if err := m.o.Install(ctx, path); err != nil {
		return err
	}
	m.setProgress(.85)
	if after, err := m.det.Detect(); err == nil && after.State != StateReady && after.Version == before.Version {
		return errors.Join(ErrNotReady{Info: after}, m.d.SetAutostart(autostart))
	}
	if err := m.checkInstalled(ctx); err != nil {
		return err
	}
	if adopt {
		if err := m.d.Start(ctx); err != nil {
			return err
		}
		return m.e.adoptRunning(ctx)
	}
	return m.startIfSelected(ctx, selected)
}

// uninstall: конфиги остаются, метку снимает prerm пакета.
// ErrMigrationUnfinished — переезд за точкой невозврата не закончен: журнал и
// копия нужны для повтора, пакет не снимается.
var ErrMigrationUnfinished = errors.New("Переезд на пакет firc не закончен: снять пакет можно после него.")

// SetMigrationHooks — переезд для снятия пакета: unfinished — отказ до opkg,
// reset — сброс журнала после удачного opkg remove.
func (m *Manager) SetMigrationHooks(unfinished func() bool, reset func() error) {
	m.migrationUnfinished, m.afterUninstall = unfinished, reset
}

func (m *Manager) uninstall(ctx context.Context) error {
	if err := m.o.Remove(ctx, PackageName); err != nil {
		return err
	}
	if m.afterUninstall == nil {
		return nil
	}
	if err := m.afterUninstall(); err != nil {
		return fmt.Errorf("пакет снят, журнал переезда остался прежним: %w", err)
	}
	return nil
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
	return fmt.Errorf("opkg %s: %w: %s", what, err, clip(out, 2048))
}

// clip — не длиннее n байт, без разрезанного символа UTF-8.
func clip(s string, n int) string {
	if len(s) <= n {
		return s
	}
	return strings.ToValidUTF8(s[:n], "")
}

func (o opkgCLI) Update(ctx context.Context) error { return opkg.Update(ctx, o.bin) }

func (o opkgCLI) Install(ctx context.Context, target string) error {
	out, err := opkg.Install(ctx, o.bin, target)
	return opkgErr("install "+target, out, err)
}

func (o opkgCLI) Remove(ctx context.Context, name string) error {
	out, err := opkg.Remove(ctx, o.bin, name)
	return opkgErr("remove "+name, out, err)
}

// Download — opkg download; если не вышло (команды может не быть в сборке
// opkg), файл берётся из фидов по Filename из opkg info и сверяется с SHA256sum
// и Size той же записи. Не прошедший сверку файл удаляется, пробуется
// следующий фид. Версия, которую не прочесть, — ошибка, файл удаляется.
// Уборка каталога dir после установки — за вызывающим.
func (o opkgCLI) Download(ctx context.Context, name, dir string) (string, string, error) {
	path, err := opkg.Download(ctx, o.bin, name, dir)
	if err == nil {
		v, verr := IPKVersion(path)
		if verr != nil {
			_ = os.Remove(path)
			return "", "", verr
		}
		return path, v, nil
	}
	path, v, ferr := o.downloadByFilename(ctx, name, dir)
	if ferr != nil {
		return "", "", errors.Join(err, ferr)
	}
	return path, v, nil
}

// Available — Version самой новой записи с Filename из opkg info.
func (o opkgCLI) Available(ctx context.Context, name string) (string, error) {
	out, err := o.run(ctx, o.bin, "info", name)
	if err != nil {
		return "", fmt.Errorf("opkg info %s: %w: %s", name, err, clip(string(out), 512))
	}
	rec := newestRecord(string(out), name)
	if rec["Version"] == "" {
		return "", fmt.Errorf("в фидах opkg нет пакета %s", name)
	}
	return rec["Version"], nil
}

// IPKVersion — Version из ./control пакета (tar.gz с control.tar.gz внутри).
// Из имени файла её не вывести: у сборок CI Entware после версии идут
// «_entware_<арх>_kn».
func IPKVersion(path string) (string, error) {
	f, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer f.Close()
	ctl, err := tgzMember(f, "control.tar.gz")
	if err != nil {
		return "", fmt.Errorf("%s: %w", filepath.Base(path), err)
	}
	body, err := tgzMember(bytes.NewReader(ctl), "control")
	if err != nil {
		return "", fmt.Errorf("%s: control.tar.gz: %w", filepath.Base(path), err)
	}
	for line := range strings.SplitSeq(string(body), "\n") {
		if v, ok := strings.CutPrefix(line, "Version:"); ok && strings.TrimSpace(v) != "" {
			return strings.TrimSpace(v), nil
		}
	}
	return "", fmt.Errorf("%s: в control нет Version", filepath.Base(path))
}

// tgzMember — содержимое файла name (с «./» или без) из tar.gz.
func tgzMember(r io.Reader, name string) ([]byte, error) {
	gz, err := gzip.NewReader(r)
	if err != nil {
		return nil, err
	}
	tr := tar.NewReader(gz)
	for {
		h, err := tr.Next()
		if err != nil {
			return nil, fmt.Errorf("нет %s: %w", name, err)
		}
		if strings.TrimPrefix(h.Name, "./") == name {
			// control — сотни байт; предел защищает от подсунутого архива.
			return io.ReadAll(io.LimitReader(tr, 1<<20))
		}
	}
}

func (o opkgCLI) downloadByFilename(ctx context.Context, name, dir string) (string, string, error) {
	out, err := o.run(ctx, o.bin, "info", name)
	if err != nil {
		return "", "", fmt.Errorf("opkg info %s: %w: %s", name, err, clip(string(out), 512))
	}
	rec := newestRecord(string(out), name)
	if len(rec) == 0 {
		return "", "", fmt.Errorf("в фидах opkg нет пакета %s", name)
	}
	file, version, sum := rec["Filename"], rec["Version"], strings.ToLower(rec["SHA256sum"])
	// Имя файла приходит из фида: путь в нём вывел бы запись из dir.
	if file == "" || filepath.Base(file) != file || !strings.HasPrefix(file, name+"_") || !strings.HasSuffix(file, ".ipk") {
		return "", "", fmt.Errorf("opkg info %s: нет годного Filename (%q)", name, file)
	}
	if version == "" {
		return "", "", fmt.Errorf("opkg info %s: нет Version", name)
	}
	if sum == "" {
		return "", "", fmt.Errorf("opkg info %s: нет SHA256sum", name)
	}
	size := int64(-1)
	if rec["Size"] != "" {
		if size, err = strconv.ParseInt(rec["Size"], 10, 64); err != nil {
			return "", "", fmt.Errorf("opkg info %s: Size %q: %w", name, rec["Size"], err)
		}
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
		if err != nil {
			err = fmt.Errorf("%w: %s", err, clip(string(out), 256))
		} else if err = checkFile(dst, sum, size); err == nil {
			return dst, version, nil
		}
		_ = os.Remove(dst)
		errs = append(errs, fmt.Errorf("%s: %w", url, err))
	}
	return "", "", errors.Join(errs...)
}

// checkFile — файл совпадает с записью фида по SHA256 и, если size >= 0, по размеру.
func checkFile(path, sum string, size int64) error {
	raw, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	if size >= 0 && int64(len(raw)) != size {
		return fmt.Errorf("размер %d, в фиде %d", len(raw), size)
	}
	h := sha256.Sum256(raw)
	if got := hex.EncodeToString(h[:]); got != sum {
		return fmt.Errorf("SHA256 %s, в фиде %s", got, sum)
	}
	return nil
}

// newestRecord — поля самой новой записи пакета с Filename в выводе opkg info.
func newestRecord(info, name string) map[string]string {
	var best map[string]string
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
		if best == nil || compareVersions(fields["Version"], best["Version"]) > 0 {
			best = fields
		}
	}
	return best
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
