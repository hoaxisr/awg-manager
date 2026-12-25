package fircmigrate

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/iproute2"
	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
)

// Пути переезда на роутере (спека п. 7.1); в шагах — под OSConfig.Root.
const (
	JournalPath = "/opt/etc/awg-manager/firc-migration.json"
	CopiesDir   = "/opt/etc/awg-manager/firc-migration"
	PkgCacheDir = "/opt/var/cache/awg-manager/firc-pkg"
	LiveDir     = "/opt/etc/firc"

	hwidPath     = "/opt/var/lib/firc/hwid"
	listsCache   = "/opt/var/lib/firc/lists"
	opkgInfoDir  = "/opt/lib/opkg/info"
	copyConfig   = "firc" // каталог копии с содержимым /opt/etc/firc
	copyHwid     = "hwid"
	copyManifest = "manifest.json"
	configPerm   = 0o600
	copyDirPerm  = 0o700
)

// legacyPackages — пакеты прежнего рантайма: пока любой стоит, состояние legacy
// (fircpkg.Detector), значит снимаются все установленные.
var legacyPackages = []string{"awgm-route", "awg-firc-runtime"}

// legacyConfigLeftovers — остальное в /opt/etc/firc (спека п. 7.2): уже в копии, удаляется.
var legacyConfigLeftovers = []string{
	"SHA256SUMS", ".awgm-disabled", "awgm-ext.json*", "awgm-pool-subnets.json",
	".awgm-uplink-inbounds.json", "recovery-state.json*", "migration-journal.json",
	"snapshots", "sr-tx", "firc-config-*",
}

// stampSyntax — штамп копии, который выдаёт Runner; иное DropCopy не удаляет.
var stampSyntax = regexp.MustCompile(`^[0-9]{8}T[0-9]{6}Z$`)

// FircAPI — то, чем verify сверяет демон; *fircpkg.Client.
type FircAPI interface {
	Groups(ctx context.Context) ([]fircpkg.GroupBrief, error)
	Tunnels(ctx context.Context) ([]fircpkg.Tunnel, error)
}

// OSConfig — зависимости шагов переезда на роутере.
type OSConfig struct {
	Root    string // "" — сам роутер
	Opkg    fircpkg.Opkg
	OpkgBin string                      // для переустановки ip-full: Opkg ставит только по одному аргументу
	CheckIP func(context.Context) error // iproute2.Check
	Daemon  fircpkg.Daemon              // скрипт S99firc: на cutover — прежнего рантайма
	API     FircAPI
	Run     Cmd
	// Enable — Engine.EnableHeld: лок уже держит Runner.
	Enable func(context.Context) error
	// DisableAndRelease — Engine.DisableHeld.
	DisableAndRelease func(context.Context) error
	// MarkWebUIOff — отметка «веб-интерфейс firc выключила панель» в settings.json.
	MarkWebUIOff func(bool) error
	// VlessToDirect переводит VLESS-сервер с выхода «через роутер» на direct; иначе ничего.
	VlessToDirect func(context.Context) error
	Warn          func(msg string)
}

type osSteps struct {
	c     OSConfig
	write func(path string, data []byte, perm os.FileMode) error // запись в /opt/etc/firc и hwid
	fsync func(path string) error                                // скачанный пакет и его каталог
}

// NewOSSteps — шаги переезда на роутере.
func NewOSSteps(c OSConfig) Steps {
	return osSteps{c: c, write: storage.AtomicWritePerm, fsync: syncDir} // open+fsync годится и для файла
}

// errPackageUnreadable — скачанного пакета нет или он не читается как пакет
// (обрыв питания между fetch и install): Runner качает его заново.
var errPackageUnreadable = errors.New("скачанный пакет пропал или повреждён")

// CopyConfigDir — каталог копии с содержимым /opt/etc/firc; Deps.CopyDir.
func CopyConfigDir(root, stamp string) string {
	return filepath.Join(root, CopiesDir, stamp, copyConfig)
}

// ReadLegacy читает конфигурацию прежнего рантайма из dir; нет файла — nil.
// ServerIface и VlessRouterMode заполняет вызывающий: это состояние панели.
// legacyConfigFiles — файлы прежнего рантайма, которые читает ReadLegacy (в его порядке).
var legacyConfigFiles = []string{"groups.yaml", "tunnels.yaml", "firc.conf", "awgm-ext.json"}

func ReadLegacy(dir string) (Legacy, error) {
	var l Legacy
	for _, f := range []struct {
		name string
		dst  *[]byte
	}{
		{"groups.yaml", &l.Groups}, {"tunnels.yaml", &l.Tunnels}, {"firc.conf", &l.Conf}, {"awgm-ext.json", &l.Ext},
	} {
		b, err := os.ReadFile(filepath.Join(dir, f.name))
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil {
			return Legacy{}, err
		}
		*f.dst = b
	}
	return l, nil
}

func (s osSteps) path(p string) string { return filepath.Join(s.c.Root, p) }

// Fetch: opkg update (сбой не мешает: списки могли остаться), opkg download в
// кэш панели. Прежние файлы кэша удаляются: путь нового пишется в журнал.
func (s osSteps) Fetch(ctx context.Context) (string, string, error) {
	dir := s.path(PkgCacheDir)
	if err := os.RemoveAll(dir); err != nil {
		return "", "", err
	}
	updErr := s.c.Opkg.Update(ctx)
	// Версия в фидах ниже минимальной — не качаем: иначе .ipk ложился бы на
	// флеш на каждой ступени лестницы. Отказ по версии — за Runner. Версию не
	// узнать — качаем: Download сам её прочтёт.
	if v, err := s.c.Opkg.Available(ctx, fircpkg.PackageName); err == nil && !fircpkg.Supported(v, fircpkg.MinVersion) {
		return v, "", nil
	}
	path, version, err := s.c.Opkg.Download(ctx, fircpkg.PackageName, dir)
	if err != nil {
		// Во вкладку — короткая причина; сырой вывод opkg по всем фидам
		// (~1 КБ) — в журнал приложения.
		full := errors.Join(err, updErr)
		s.c.Warn("загрузка пакета firc: " + full.Error())
		reason := briefOpkgError(err)
		if updErr != nil {
			reason += "; " + briefOpkgError(updErr)
		}
		return "", "", errors.New(clipRunes(reason, maxReason))
	}
	// Путь уйдёт в журнал, а cutover начнётся через секунды: файл и запись о
	// нём в каталоге — на флеш до этого (порядок storage.CommitFile, F375).
	if err := s.fsync(path); err != nil {
		return "", "", err
	}
	if err := s.fsync(dir); err != nil {
		return "", "", err
	}
	return version, path, nil
}

// maxReason — предел причины сбоя загрузки во вкладке, в символах.
const maxReason = 200

// briefOpkgError — первая строка ошибки opkg; за заголовком «Collected
// errors:» — с первой строкой списка, иначе причина пуста по смыслу.
func briefOpkgError(err error) string {
	var lines []string
	for _, l := range strings.Split(err.Error(), "\n") {
		if l = strings.TrimSpace(l); l != "" {
			lines = append(lines, l)
		}
	}
	if len(lines) == 0 {
		return ""
	}
	if strings.HasSuffix(lines[0], "Collected errors:") && len(lines) > 1 {
		return lines[0] + " " + lines[1]
	}
	return lines[0]
}

// clipRunes — s не длиннее n символов, обрезанное — с «…».
func clipRunes(s string, n int) string {
	r := []rune(s)
	if len(r) <= n {
		return s
	}
	return string(r[:n-1]) + "…"
}

// Copy собирает копию во временном каталоге и переименовывает его в <stamp>:
// недоделанной копии под именем штампа не бывает. Файлы синкаются: копия —
// источник cutover и возврата.
func (s osSteps) Copy(ctx context.Context, stamp string, m Manifest) error {
	if !stampSyntax.MatchString(stamp) {
		return fmt.Errorf("штамп копии %q", stamp)
	}
	root := s.path(CopiesDir)
	if err := os.MkdirAll(root, copyDirPerm); err != nil {
		return err
	}
	partial := filepath.Join(root, "."+stamp+".partial")
	err := func() error {
		if err := os.RemoveAll(partial); err != nil {
			return err
		}
		if err := os.Mkdir(partial, copyDirPerm); err != nil {
			return err
		}
		if err := copyTree(s.path(LiveDir), filepath.Join(partial, copyConfig)); err != nil {
			return fmt.Errorf("копия %s: %w", LiveDir, err)
		}
		if err := copyFile(s.path(hwidPath), filepath.Join(partial, copyHwid), configPerm); err != nil && !errors.Is(err, os.ErrNotExist) {
			return fmt.Errorf("копия %s: %w", hwidPath, err)
		}
		mb, err := json.MarshalIndent(m, "", "  ")
		if err != nil {
			return err
		}
		if err := storage.AtomicWritePerm(filepath.Join(partial, copyManifest), mb, configPerm); err != nil {
			return err
		}
		if err := os.Rename(partial, filepath.Join(root, stamp)); err != nil {
			return err
		}
		return syncDir(root)
	}()
	if err != nil {
		return errors.Join(err, os.RemoveAll(partial))
	}
	return nil
}

// copyTree копирует каталог: файлы с режимом, ссылки ссылками. Нет src — пустой каталог.
func copyTree(src, dst string) error {
	if _, err := os.Lstat(src); errors.Is(err, os.ErrNotExist) {
		return os.Mkdir(dst, copyDirPerm)
	}
	return filepath.WalkDir(src, func(p string, d os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(src, p)
		if err != nil {
			return err
		}
		target := filepath.Join(dst, rel)
		info, err := d.Info()
		if err != nil {
			return err
		}
		switch {
		case d.IsDir():
			return os.Mkdir(target, info.Mode().Perm()|0o700)
		case info.Mode()&os.ModeSymlink != 0:
			link, err := os.Readlink(p)
			if err != nil {
				return err
			}
			return os.Symlink(link, target)
		case info.Mode().IsRegular():
			return copyFile(p, target, info.Mode().Perm())
		}
		return nil // сокеты, fifo — не конфигурация
	})
}

func copyFile(src, dst string, perm os.FileMode) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.OpenFile(dst, os.O_WRONLY|os.O_CREATE|os.O_EXCL, perm)
	if err != nil {
		return err
	}
	if _, err := io.Copy(out, in); err != nil {
		out.Close()
		return err
	}
	if err := out.Sync(); err != nil {
		out.Close()
		return err
	}
	return out.Close()
}

func syncDir(dir string) error {
	d, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer d.Close()
	return d.Sync()
}

// Cutover — точка невозврата (спека п. 7.1, п. 8). Каждый шаг повторяем:
// повтор после частичного прохода доделывает остальное.
func (s osSteps) Cutover(ctx context.Context, stamp string, c Converted) error {
	if err := s.c.Daemon.Stop(ctx); err != nil {
		return fmt.Errorf("стоп прежнего демона: %w", err)
	}
	if err := SweepLegacy(ctx, s.c.Run, s.c.Root, s.c.Warn); err != nil {
		return fmt.Errorf("уборка правил прежнего рантайма: %w", err)
	}
	for _, pkg := range legacyPackages {
		if _, err := os.Stat(s.path(filepath.Join(opkgInfoDir, pkg+".list"))); errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err := s.c.Opkg.Remove(ctx, pkg); err != nil {
			return err
		}
	}
	if err := s.removeLeftovers(); err != nil {
		return err
	}
	// Отметка — до правки firc.conf: при сбое записи панель при удалении лишь
	// «включит» и так включённый интерфейс (как Manager.webUIOff).
	if err := s.c.MarkWebUIOff(true); err != nil {
		return fmt.Errorf("отметка веб-интерфейса: %w", err)
	}
	for _, f := range []struct {
		name string
		data []byte
	}{{"groups.yaml", c.Groups}, {"tunnels.yaml", c.Tunnels}, {"firc.conf", c.Conf}} {
		if f.data == nil {
			continue
		}
		if err := s.write(s.path(filepath.Join(LiveDir, f.name)), f.data, configPerm); err != nil {
			return err
		}
	}
	if err := s.restoreHwid(stamp); err != nil {
		return err
	}
	if err := s.writeFlag(); err != nil {
		return err
	}
	if err := s.c.VlessToDirect(ctx); err != nil {
		s.c.Warn("VLESS-сервер не переведён на прямой выход, смените режим вручную: " + err.Error())
	}
	return nil
}

// removeLeftovers — бинари прежнего пакета, если opkg их не снял, остатки в
// /opt/etc/firc и кэш списков (его перекачает демон).
func (s osSteps) removeLeftovers() error {
	paths := []string{s.path("/opt/sbin/fircd"), s.path("/opt/sbin/tunvless"), s.path(listsCache)}
	// У пакета firc /opt/bin/fircd — сам бинарь, у прежнего рантайма — ссылка.
	if st, err := os.Lstat(s.path(legacyFircdLink)); err == nil && st.Mode()&os.ModeSymlink != 0 {
		paths = append(paths, s.path(legacyFircdLink))
	}
	for _, pat := range legacyConfigLeftovers {
		m, err := filepath.Glob(filepath.Join(s.path(LiveDir), pat))
		if err != nil {
			return err
		}
		paths = append(paths, m...)
	}
	var errs []error
	for _, p := range paths {
		if err := os.RemoveAll(p); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}

// restoreHwid возвращает hwid из копии: prerm прежнего пакета его удаляет, а
// подписки к нему привязаны. Не было в копии — нечего возвращать.
func (s osSteps) restoreHwid(stamp string) error {
	b, err := os.ReadFile(filepath.Join(s.path(CopiesDir), stamp, copyHwid))
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	return s.write(s.path(hwidPath), b, configPerm)
}

func (s osSteps) writeFlag() error {
	return s.write(s.path(fircpkg.FlagPath), nil, storage.FilePermission)
}

// Install ставит скачанный на fetch файл: сети не нужно. Метка уже стоит —
// postinst пакета демон не поднимает. Пакет firc поддерживаемой версии уже
// стоит (поставлен руками) — шаг пройден. Файла нет или он не читается как
// пакет — errPackageUnreadable.
func (s osSteps) Install(ctx context.Context, pkgPath string) error {
	if info, err := fircpkg.NewDetector(s.c.Root).Detect(); err == nil && info.State == fircpkg.StateReady {
		return nil
	}
	if _, err := fircpkg.IPKVersion(pkgPath); err != nil {
		return fmt.Errorf("%w: %w", errPackageUnreadable, err)
	}
	return s.c.Opkg.Install(ctx, pkgPath)
}

// EnsureIP — firc зовёт /opt/sbin/ip; у части пользователей ссылка ломается
// при «установленном» ip-full, и лечит только переустановка пакета.
func (s osSteps) EnsureIP(ctx context.Context) error {
	return iproute2.Ensure(ctx, s.c.CheckIP, func(c context.Context) error {
		out, err := opkg.Install(c, s.c.OpkgBin, "--force-reinstall", "ip-full")
		if err != nil {
			return fmt.Errorf("%w: %s", err, out)
		}
		return nil
	})
}

// Enable — путь Engine.Enable: занятый sing-box не ошибка, AWGM Route
// остаётся выключенным.
func (s osSteps) Enable(ctx context.Context) (bool, error) {
	err := s.c.Enable(ctx)
	if errors.Is(err, fircpkg.ErrSingboxActive) {
		return false, nil
	}
	return err == nil, err
}

func (s osSteps) Verify(ctx context.Context, groups, tunnels int) error {
	g, err := s.c.API.Groups(ctx)
	if err != nil {
		return err
	}
	t, err := s.c.API.Tunnels(ctx)
	if err != nil {
		return err
	}
	if len(g) != groups || len(t) != tunnels {
		return fmt.Errorf("демон загрузил групп %d и туннелей %d, перенесено %d и %d", len(g), len(t), groups, tunnels)
	}
	return nil
}

// DisableAndRelease выключает AWGM Route под локом Runner и ставит метку пакета
// firc в любом случае: у DisableHeld в legacy метка — прежнего рантайма.
func (s osSteps) DisableAndRelease(ctx context.Context) error {
	return errors.Join(s.c.DisableAndRelease(ctx), s.writeFlag())
}

// DropPackage удаляет скачанный пакет: флеш маленький. Только из кэша панели.
func (s osSteps) DropPackage(pkgPath string) {
	pkgPath = filepath.Clean(pkgPath)
	if filepath.Dir(pkgPath) != s.path(PkgCacheDir) || !strings.HasSuffix(pkgPath, ".ipk") {
		s.c.Warn("скачанный пакет вне кэша, не удалён: " + pkgPath)
		return
	}
	if err := os.Remove(pkgPath); err != nil && !errors.Is(err, os.ErrNotExist) {
		s.c.Warn("скачанный пакет не удалён: " + err.Error())
	}
}

func (s osSteps) Copies() ([]string, error) {
	ents, err := os.ReadDir(s.path(CopiesDir))
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var out []string // ReadDir сортирует по имени — по штампу, то есть по времени
	for _, e := range ents {
		if e.IsDir() && stampSyntax.MatchString(e.Name()) {
			out = append(out, e.Name())
		}
	}
	return out, nil
}

func (s osSteps) DropCopy(stamp string) error {
	if !stampSyntax.MatchString(stamp) {
		return fmt.Errorf("штамп копии %q", stamp)
	}
	root := s.path(CopiesDir)
	return errors.Join(
		os.RemoveAll(filepath.Join(root, stamp)),
		os.RemoveAll(filepath.Join(root, "."+stamp+".partial")),
	)
}
