// Package install — установка бинарей wg-obfuscator: пины сборок, докачка
// бинаря, если его нет или он не совпал с пином, статус и удаление.
package install

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"

	"github.com/hoaxisr/awg-manager/internal/childproc"
)

// defaultBinDir — прод-каталог бинарей: /opt/bin/awgm-wg-obfuscator-<flavor>.
const defaultBinDir = "/opt/bin"

// Downloader — узкий контракт загрузки (форма childproc.Downloader). Прод-обёртку
// над общим downloader.Service строит проводка.
type Downloader interface {
	// DownloadFile кладёт url в destPath (режим 0644, не атомарно — активацию
	// делает childproc.Install через chmod+rename). maxBytes — жёсткий потолок
	// передачи.
	DownloadFile(ctx context.Context, url, destPath string, maxBytes int64) error
}

// Deps — зависимости пакета.
type Deps struct {
	// Arch — ключ архитектуры сборки (detectArch()). Нет секции в пине =
	// установка недоступна.
	Arch string
	// Downloader — загрузчик; nil = установка недоступна.
	Downloader Downloader
	// Warn/Info — app-журнал (необязательны).
	Warn func(msg string)
	Info func(msg string)
	// InstanceCount — сколько туннелей держат бинарь подсистемы (включая
	// выключенные). Гейт удаления; nil = удаление недоступно. Отказ чтения —
	// не ноль: без ответа гейт закрывается.
	InstanceCount func(subsystem string) (int, error)
}

// Status — статус установки одной подсистемы. Имена полей — контракт фронта.
type Status struct {
	ClearBlocked bool `json:"clearBlocked,omitempty"`
	HasDownload  bool `json:"hasDownload,omitempty"`
	// BinariesPresent — исполняемый бинарь лежит на диске.
	BinariesPresent bool `json:"binariesPresent"`
	// InstallAvailable — для этой арки есть пин и подключён загрузчик.
	InstallAvailable bool `json:"installAvailable"`
	// InstallVersion — версия, которую поставит установка (пин сборки).
	InstallVersion string `json:"installVersion,omitempty"`
	// InstalledVersion — версия на диске: только когда бинарь совпал с пином.
	InstalledVersion string `json:"installedVersion,omitempty"`
	// UpdateAvailable — бинаря нет либо он не тот, что в пине.
	UpdateAvailable bool `json:"updateAvailable"`
	// Installing — установка или удаление идёт прямо сейчас.
	Installing bool `json:"installing"`
	// Instances — сколько туннелей держат бинарь: гейт удаления.
	Instances int `json:"instances"`
}

// ErrInstancesExist — удаление отклонено: бинарём ещё пользуются.
var ErrInstancesExist = errors.New("сначала удалите туннели с этим обфускатором")

// subsys — один обфускатор: где его бинарь, какой у него пин и не идёт ли
// прямо сейчас установка.
type subsys struct {
	name string
	bin  string
	spec *BinarySpec

	// Кеш сверки бинаря с пином (см. binaryMatchesSpec).
	matchMu   sync.Mutex
	matchKey  string
	matchFile os.FileInfo
	matchVal  bool

	installMu sync.Mutex
}

// Service — установка бинарей обфускатора.
type Service struct {
	deps Deps
	subs map[string]*subsys
}

func New(d Deps) *Service {
	return &Service{
		deps: d,
		subs: map[string]*subsys{
			"obf-phobos": {
				name: "obf-phobos",
				bin:  filepath.Join(defaultBinDir, "awgm-wg-obfuscator-phobos"),
				spec: archSpec(ObfPhobosEmbeddedBinaries, d.Arch),
			},
		},
	}
}

func archSpec(table map[string]BinarySpec, arch string) *BinarySpec {
	spec, ok := table[arch]
	if !ok {
		return nil
	}
	return &spec
}

// EnsureInstalled — путь к бинарю подсистемы ("obf-phobos");
// если бинаря нет или он не совпадает с пином, докачивает. Установка
// сериализована: второй параллельный вызов получает отказ.
func (s *Service) EnsureInstalled(ctx context.Context, subsystem string) (string, error) {
	ctx, leave, err := maintenance.Default.Begin(ctx, true)
	if err != nil {
		return "", err
	}
	defer leave()
	sub, err := s.pick(subsystem)
	if err != nil {
		return "", err
	}
	if sub.binaryMatchesSpec() {
		return sub.bin, nil
	}
	if sub.spec == nil || s.deps.Downloader == nil {
		return "", fmt.Errorf("установка недоступна: для этой архитектуры нет закреплённой сборки %s", sub.name)
	}
	if !sub.installMu.TryLock() {
		return "", errors.New("установка уже выполняется")
	}
	defer sub.installMu.Unlock()

	if sub.binaryMatchesSpec() {
		return sub.bin, nil
	}
	if st, e := os.Lstat(sub.bin); e == nil {
		if !st.Mode().IsRegular() {
			return "", errors.New("неподходящий тип файла бинарника")
		}
		if st.Mode().Perm()&0111 == 0 {
			valid, e := httpdownload.Candidate(ctx, sub.bin, sub.spec.SHA256, sub.spec.Size, sub.spec.Size)
			if e != nil {
				return "", e
			}
			if valid {
				f, e := os.Open(sub.bin)
				if e != nil {
					return "", e
				}
				defer f.Close()
				now, e := f.Stat()
				if e != nil {
					return "", e
				}
				if !os.SameFile(st, now) || st.Size() != now.Size() || !st.ModTime().Equal(now.ModTime()) {
					return "", errors.New("бинарник изменился")
				}
				if e = maintenance.Commit(ctx); e != nil {
					return "", e
				}
				if e = f.Chmod(0755); e != nil {
					return "", e
				}
				if !sub.binaryMatchesSpec() {
					return "", errors.New("не удалось подтвердить исполняемый файл")
				}
				return sub.bin, nil
			}
		}
	} else if !os.IsNotExist(e) {
		return "", e
	}
	err = childproc.Install(ctx, s.deps.Downloader, sub.bin, sub.spec.URL, sub.spec.SHA256, sub.spec.Size)
	var ce *childproc.ChecksumError
	if errors.As(err, &ce) {
		s.warn(fmt.Sprintf("%s: sha256 mismatch: got %s, want %s", sub.spec.URL, ce.Got, ce.Want))
	}
	if err != nil {
		return "", err
	}
	s.info(fmt.Sprintf("%s v%s установлен: %s", sub.name, sub.spec.Version, sub.bin))
	return sub.bin, nil
}

// Status — статус установки подсистемы ("obf-phobos").
func (s *Service) Status(subsystem string) (Status, error) {
	sub, err := s.pick(subsystem)
	if err != nil {
		return Status{}, err
	}
	st := Status{
		BinariesPresent:  binaryPresent(sub.bin),
		InstallAvailable: sub.spec != nil && s.deps.Downloader != nil,
		Installing:       sub.isBusy(),
	}
	if reader, ok := s.deps.Downloader.(interface{ HasRemainder(string) bool }); ok && !st.BinariesPresent {
		st.HasDownload = reader.HasRemainder(sub.bin + ".tmp")
		_, statErr := os.Lstat(sub.bin)
		_, cleaner := s.deps.Downloader.(interface{ DiscardPartial(string) error })
		st.ClearBlocked = st.HasDownload && (!os.IsNotExist(statErr) || !cleaner || s.deps.InstanceCount == nil)
	}
	if sub.spec != nil {
		st.InstallVersion = sub.spec.Version
	}
	match := sub.binaryMatchesSpec()
	if match {
		st.InstalledVersion = sub.spec.Version
	}
	st.UpdateAvailable = st.InstallVersion != "" && !match
	if s.deps.InstanceCount != nil {
		// Отказ чтения показывается нулём: гейт всё равно на Uninstall, а
		// статус опрашивается постоянно.
		if n, err := s.deps.InstanceCount(sub.name); err == nil {
			st.Instances = n
		} else if st.HasDownload {
			st.ClearBlocked = true
		}
	}
	return st, nil
}

// Uninstall удаляет бинарь подсистемы. Гейт: ни одного туннеля с этим
// обфускатором, включая выключенные, — снятый из-под живой записи бинарь
// оставил бы туннель, который нечем запустить. Без счётчика удаление не
// пускается (fail-closed). Идемпотентно: отсутствующий файл не ошибка.
func (s *Service) Uninstall(subsystem string) error     { return s.remove(subsystem, false) }
func (s *Service) ClearDownload(subsystem string) error { return s.remove(subsystem, true) }
func (s *Service) remove(subsystem string, partialOnly bool) error {
	ctx := context.Background()
	ctx, leave, err := maintenance.Default.Begin(ctx, true)
	if err != nil {
		return err
	}
	defer leave()
	if err := maintenance.Commit(ctx); err != nil {
		return err
	}
	sub, err := s.pick(subsystem)
	if err != nil {
		return err
	}
	if s.deps.InstanceCount == nil {
		return errors.New("удаление недоступно: счётчик туннелей не подключён")
	}
	// Замок берётся ДО проверок и держится до конца: иначе между проверкой и
	// Remove успевала стартовать установка и снос уносил свежий бинарь.
	if !sub.installMu.TryLock() {
		return errors.New("установка уже выполняется")
	}
	defer sub.installMu.Unlock()

	n, err := s.deps.InstanceCount(sub.name)
	if err != nil {
		return fmt.Errorf("не прочитать записи туннелей: %w", err)
	}
	if n > 0 {
		return fmt.Errorf("%w: их %d", ErrInstancesExist, n)
	}
	if partialOnly {
		if _, e := os.Lstat(sub.bin); e == nil {
			return errors.New("бинарь уже установлен, обновите статус")
		} else if !os.IsNotExist(e) {
			return e
		}
	}
	if cleaner, ok := s.deps.Downloader.(interface{ DiscardPartial(string) error }); ok {
		if err := cleaner.DiscardPartial(sub.bin + ".tmp"); err != nil {
			return err
		}
		if partialOnly {
			return nil
		}
	} else if partialOnly {
		return errors.New("очистка загрузки недоступна")
	}
	if err := os.Remove(sub.bin); err != nil && !os.IsNotExist(err) {
		return err
	}
	// Кеш сверки с пином ключуется по mtime+size и инвалидируется сам.
	s.info(fmt.Sprintf("%s удалён: %s", sub.name, sub.bin))
	return nil
}

func (s *Service) pick(name string) (*subsys, error) {
	sub, ok := s.subs[strings.TrimSpace(name)]
	if !ok {
		return nil, fmt.Errorf("неизвестная подсистема %q: ожидается obf-phobos", name)
	}
	return sub, nil
}

// isBusy — идёт ли сейчас установка или удаление.
func (sub *subsys) isBusy() bool {
	if sub.installMu.TryLock() {
		sub.installMu.Unlock()
		return false
	}
	return true
}

// binaryPresent — по пути лежит исполняемый обычный файл.
func binaryPresent(path string) bool {
	st, err := os.Lstat(path)
	return err == nil && st.Mode().IsRegular() && st.Size() > 0 && st.Mode().Perm()&0111 != 0
}

// binaryMatchesSpec — совпадает ли бинарь на диске с SHA256 из пина сборки.
//
// Единственный источник бинарей — зеркало по пину; в IPK они не кладутся.
// Факта «файл на месте» мало: протухший бинарь не знает новых флагов.
//
// Результат кешируется по mtime+size: сверка читает файл целиком, а зовётся на
// каждом старте релея. Ключ меняется при любой перезаписи бинаря, так что
// установка инвалидирует кеш сама.
func (sub *subsys) binaryMatchesSpec() bool {
	if sub.spec == nil || sub.spec.SHA256 == "" {
		return false
	}
	st, e := os.Lstat(sub.bin)
	if e != nil || !st.Mode().IsRegular() || st.Mode().Perm()&0111 == 0 || st.Size() == 0 {
		return false
	}
	key := sub.spec.SHA256 + "|" + fileFingerprint(sub.bin)

	sub.matchMu.Lock()
	defer sub.matchMu.Unlock()
	if key == sub.matchKey && sub.matchFile != nil && os.SameFile(st, sub.matchFile) {
		return sub.matchVal
	}
	got, err := sha256File(sub.bin)
	match := err == nil && strings.EqualFold(got, sub.spec.SHA256)
	sub.matchKey, sub.matchVal, sub.matchFile = key, match, st
	return match
}

// fileFingerprint — дешёвая замена содержимому файла: mtime+size. Пустая
// строка для отсутствующего файла.
func fileFingerprint(path string) string {
	fi, err := os.Stat(path)
	if err != nil {
		return ""
	}
	return fmt.Sprintf("%d_%d", fi.ModTime().UnixNano(), fi.Size())
}

func sha256File(path string) (string, error) {
	f, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer f.Close()
	h := sha256.New()
	if _, err := io.Copy(h, f); err != nil {
		return "", err
	}
	return hex.EncodeToString(h.Sum(nil)), nil
}

func (s *Service) warn(msg string) {
	if s.deps.Warn != nil {
		s.deps.Warn(msg)
	}
}

func (s *Service) info(msg string) {
	if s.deps.Info != nil {
		s.deps.Info(msg)
	}
}
