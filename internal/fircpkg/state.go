// Package fircpkg — ядро управления пакетом firc: что стоит на роутере и как
// панель с ним работает.
package fircpkg

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"gopkg.in/yaml.v3"
)

// PackageName — пакет Entware, которым ставится firc.
const PackageName = "firc"

// MinVersion — минимальная версия пакета firc, с которой работает панель.
// Переменная, чтобы тесты могли её подменить.
var MinVersion = "0.8.7" // первый выпуск firc с меткой «выключено»; 0.8.6 её не знает

// State — что стоит на роутере.
type State string

const (
	StateAbsent      State = "absent"      // ни пакета firc, ни прежнего рантайма, ни fircd
	StateLegacy      State = "legacy"      // прежний рантайм: идёт переезд
	StateReady       State = "ready"       // пакет firc подходящей версии
	StateUnsupported State = "unsupported" // firc старой версии или fircd без пакета
)

// Info — состояние пакета. Version — версия пакета firc, если он стоит;
// Reason объясняет StateUnsupported.
type Info struct {
	State   State
	Version string
	Reason  string
	// NoRuntime — legacy только по файлам: прежнего рантайма (пакета, скрипта,
	// демона) нет, запускать и перезапускать нечего.
	NoRuntime bool
}

const (
	opkgInfoDir = "/opt/lib/opkg/info"
	sbinFircd   = "/opt/sbin/fircd"
	binFircd    = "/opt/bin/fircd"
	fircConfDir = "/opt/etc/firc"
)

// legacyPackages — пакеты прежнего рантайма. Пакет awg-manager прежний рантайм,
// только если в его списке есть /opt/sbin/fircd (сборка с рантаймом внутри).
var legacyPackages = []string{"awgm-route", "awg-firc-runtime"}

// stampWindow — насколько свежую отметку времени кэш не принимает: повторная
// запись в тот же такт часов ФС отметку не меняет.
const stampWindow = 2 * time.Second

// Detector определяет состояние пакета под корнем root ("" — сам роутер).
// Результат кэшируется до смены отметок каталога opkg, firc.control, бинарей
// и файлов прежнего формата в /opt/etc/firc.
type Detector struct {
	root string

	mu       sync.Mutex
	migrated func() bool
	// ignoreFiles — снимок migrated для scan и кэша.
	ignoreFiles bool
	cached      bool
	key         [10]fileStamp
	result      Info
}

// SetMigrated — переезд хоть раз доходил до конца: признаки прежнего рантайма
// по одним файлам больше не действуют (п. 6.1).
func (d *Detector) SetMigrated(f func() bool) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.migrated = f
}

// NewDetector создаёт детектор для установки под корнем root.
func NewDetector(root string) *Detector {
	if root == "/" {
		root = ""
	}
	return &Detector{root: root}
}

func (d *Detector) path(p string) string { return filepath.Join(d.root, p) }

type fileStamp struct {
	exists bool
	mtime  int64
	size   int64
	mode   os.FileMode
}

func stampOf(info os.FileInfo, err error) fileStamp {
	if err != nil {
		return fileStamp{}
	}
	return fileStamp{exists: true, mtime: info.ModTime().UnixNano(), size: info.Size(), mode: info.Mode()}
}

// Detect возвращает состояние пакета. Ошибка значит, что прочитать каталог
// opkg не вышло: это не absent, вызывающий обязан считать состояние неизвестным.
func (d *Detector) Detect() (Info, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	key := [10]fileStamp{
		stampOf(os.Stat(d.path(opkgInfoDir))),
		stampOf(os.Stat(d.path(filepath.Join(opkgInfoDir, PackageName+".control")))),
		stampOf(os.Lstat(d.path(sbinFircd))),
		stampOf(os.Stat(d.path(sbinFircd))),
		stampOf(os.Lstat(d.path(binFircd))),
		stampOf(os.Stat(d.path(binFircd))),
		stampOf(os.Lstat(d.path(filepath.Join(fircConfDir, "awgm-ext.json")))),
		stampOf(os.Stat(d.path(filepath.Join(fircConfDir, "tunnels.yaml")))),
		stampOf(os.Lstat(d.path(initScript))),
		stampOf(os.Stat(d.path(filepath.Join(fircConfDir, "groups.yaml")))),
	}
	ignore := d.migrated != nil && d.migrated()
	if d.cached && d.key == key && d.ignoreFiles == ignore {
		return d.result, nil
	}
	d.cached, d.ignoreFiles = false, ignore
	info, err := d.scan()
	if err != nil {
		return Info{}, fmt.Errorf("состояние пакета firc: %w", err)
	}
	now := time.Now().UnixNano()
	for _, s := range key {
		if age := now - s.mtime; s.exists && age < int64(stampWindow) && age > -int64(stampWindow) {
			return info, nil
		}
	}
	d.cached, d.key, d.result = true, key, info
	return info, nil
}

func (d *Detector) scan() (Info, error) {
	infoDir := d.path(opkgInfoDir)
	entries, err := os.ReadDir(infoDir)
	if err != nil && !os.IsNotExist(err) {
		return Info{}, err
	}
	names := make(map[string]bool, len(entries))
	for _, e := range entries {
		names[e.Name()] = true
	}

	// Прежний рантайм проверяется первым: пока он в opkg, переезд не закончен,
	// даже если пакет firc уже поставлен.
	for _, pkg := range legacyPackages {
		if names[pkg+".list"] {
			return Info{State: StateLegacy}, nil
		}
	}
	if names["awg-manager.list"] {
		owns, err := listHas(filepath.Join(infoDir, "awg-manager.list"), sbinFircd)
		if err != nil {
			return Info{}, err
		}
		if owns {
			return Info{State: StateLegacy}, nil
		}
	}

	if names[PackageName+".control"] {
		version, err := controlVersion(filepath.Join(infoDir, PackageName+".control"))
		if err != nil {
			return Info{}, err
		}
		if !Supported(version, MinVersion) {
			return Info{State: StateUnsupported, Version: version,
				Reason: fmt.Sprintf("версия firc %s ниже минимальной %s", version, MinVersion)}, nil
		}
		return Info{State: StateReady, Version: version}, nil
	}

	// Пакета нет, а файлы прежнего рантайма лежат (его сняла прежняя панель,
	// сохранив конфигурацию) — их переводит обычный переезд: пакет, поставленный
	// поверх, встал бы с включённым веб-интерфейсом и отверг бы tunnels.yaml.
	// Нечитаемый файл — не признак и не сбой детектора для всей панели:
	// ошибку покажет «Установить» (Manager.install).
	if files, _ := legacyFormat(d.path(fircConfDir)); len(files) > 0 && !d.ignoreFiles {
		// Бинарь или скрипт вне opkg — рантайм есть (п. 6.1): запуск через
		// S99firc и обычная парковка sing-box на старте.
		runtime := false
		for _, p := range []string{sbinFircd, binFircd, initScript} {
			if _, err := os.Lstat(d.path(p)); err == nil {
				runtime = true
			} else if !os.IsNotExist(err) {
				return Info{}, err
			}
		}
		return Info{State: StateLegacy, Reason: "файлы прежнего рантайма без пакета", NoRuntime: !runtime}, nil
	}

	for _, p := range []string{sbinFircd, binFircd} {
		if _, err := os.Lstat(d.path(p)); err == nil {
			return Info{State: StateUnsupported, Reason: p + " есть, а пакета firc нет"}, nil
		} else if !os.IsNotExist(err) {
			return Info{}, err
		}
	}
	return Info{State: StateAbsent}, nil
}

// legacyFormat — в dir конфигурация прежнего рантайма: верхний ключ
// configVersion в tunnels.yaml (строгий загрузчик mt-c такой файл отвергает
// целиком) либо awgm-ext.json вместе с groups.yaml без configVersion (mt-c
// пишет его в groups.yaml). Одиночный awgm-ext.json рядом с файлами mt-c — не
// признак: mt-c его не читает (решение владельца 07.12, R3-4). Нечитаемый
// tunnels.yaml без других признаков — ошибка: формат не определён. Отдаёт
// пути файлов-признаков; пусто — не прежний формат.
func legacyFormat(dir string) ([]string, error) {
	tunnelsPath := filepath.Join(dir, "tunnels.yaml")
	cv, _, tunnelsErr := hasConfigVersion(tunnelsPath)
	if tunnelsErr == nil && cv {
		return []string{tunnelsPath}, nil
	}
	if tunnelsErr != nil {
		// Выхода из интерфейса нет: текст говорит, что сделать руками.
		tunnelsErr = fmt.Errorf("файл %s не читается (%w): исправьте или удалите его", tunnelsPath, tunnelsErr)
	}
	extPath, groupsPath := filepath.Join(dir, "awgm-ext.json"), filepath.Join(dir, "groups.yaml")
	if _, err := os.Lstat(extPath); errors.Is(err, os.ErrNotExist) {
		return nil, tunnelsErr
	} else if err != nil {
		return nil, err
	}
	cv, exists, err := hasConfigVersion(groupsPath)
	if err != nil || !exists || cv {
		return nil, errors.Join(tunnelsErr, err)
	}
	return []string{extPath, groupsPath}, nil
}

// hasConfigVersion — верхний ключ configVersion в YAML-файле; exists — файл есть.
func hasConfigVersion(path string) (cv, exists bool, err error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return false, false, nil
	}
	if err != nil {
		return false, true, err
	}
	var top map[string]yaml.Node
	if err := yaml.Unmarshal(raw, &top); err != nil {
		return false, true, err
	}
	_, cv = top["configVersion"]
	return cv, true, nil
}

// listHas — есть ли файл в списке пакета opkg. Снятый между чтением каталога и
// списка пакет — «нет».
func listHas(listPath, file string) (bool, error) {
	data, err := os.ReadFile(listPath)
	if os.IsNotExist(err) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	for _, line := range strings.Split(string(data), "\n") {
		name, _, _ := strings.Cut(line, "\t") // новый opkg дописывает режим файла
		if strings.TrimSpace(name) == file {
			return true, nil
		}
	}
	return false, nil
}

// controlVersion — поле Version из control-файла пакета; "" если его нет.
func controlVersion(controlPath string) (string, error) {
	data, err := os.ReadFile(controlPath)
	if os.IsNotExist(err) {
		return "", nil
	}
	if err != nil {
		return "", err
	}
	for _, line := range strings.Split(string(data), "\n") {
		if v, ok := strings.CutPrefix(line, "Version:"); ok {
			return strings.TrimSpace(v), nil
		}
	}
	return "", nil
}

// Supported — версия пакета не ниже min. Пустая версия не поддерживается.
// Сравнение как у opkg/dpkg: ревизия после последнего «-», «~» младше конца
// строки (0.8.6~git < 0.8.6). Эпоха («N:») не разбирается — у firc её нет.
//
// internal/sys/semver не подходит: «~» он не знает и «6~git» читает как 0.
func Supported(version, min string) bool {
	if version == "" {
		return false
	}
	return compareVersions(version, min) >= 0
}

func compareVersions(a, b string) int {
	ua, ra := splitRevision(a)
	ub, rb := splitRevision(b)
	if c := verrevcmp(ua, ub); c != 0 {
		return c
	}
	return verrevcmp(ra, rb)
}

func splitRevision(v string) (upstream, revision string) {
	if i := strings.LastIndexByte(v, '-'); i >= 0 {
		return v[:i], v[i+1:]
	}
	return v, ""
}

func isDigit(c byte) bool { return c >= '0' && c <= '9' }

func isLetter(c byte) bool { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') }

// order — вес нецифрового символа: «~» младше конца строки (0), буквы младше
// прочих знаков.
func order(c byte) int {
	switch {
	case c == 0, isDigit(c):
		return 0
	case isLetter(c):
		return int(c)
	case c == '~':
		return -1
	default:
		return int(c) + 256
	}
}

// verrevcmp — сравнение частей версии по алгоритму dpkg: чередуются нецифровые
// участки (посимвольно по order) и числа (численно).
func verrevcmp(a, b string) int {
	at := func(s string, i int) byte {
		if i < len(s) {
			return s[i]
		}
		return 0
	}
	i, j := 0, 0
	for i < len(a) || j < len(b) {
		for (i < len(a) && !isDigit(a[i])) || (j < len(b) && !isDigit(b[j])) {
			if oa, ob := order(at(a, i)), order(at(b, j)); oa != ob {
				return sign(oa - ob)
			}
			i++
			j++
		}
		for i < len(a) && a[i] == '0' {
			i++
		}
		for j < len(b) && b[j] == '0' {
			j++
		}
		firstDiff := 0
		for i < len(a) && j < len(b) && isDigit(a[i]) && isDigit(b[j]) {
			if firstDiff == 0 {
				firstDiff = int(a[i]) - int(b[j])
			}
			i++
			j++
		}
		if i < len(a) && isDigit(a[i]) {
			return 1
		}
		if j < len(b) && isDigit(b[j]) {
			return -1
		}
		if firstDiff != 0 {
			return sign(firstDiff)
		}
	}
	return 0
}

func sign(n int) int {
	switch {
	case n < 0:
		return -1
	case n > 0:
		return 1
	}
	return 0
}
