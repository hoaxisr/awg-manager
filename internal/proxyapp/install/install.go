// Package install — установка бинарей wg-obfuscator: пины сборок и докачка
// бинаря, если его нет или он не совпал с пином.
package install

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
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
}

// subsys — один обфускатор: где его бинарь, какой у него пин и не идёт ли
// прямо сейчас установка.
type subsys struct {
	name string
	bin  string
	spec *BinarySpec

	// Кеш сверки бинаря с пином (см. binaryMatchesSpec).
	matchMu  sync.Mutex
	matchKey string
	matchVal bool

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
			"obf-clusterm": {
				name: "obf-clusterm",
				bin:  filepath.Join(defaultBinDir, "awgm-wg-obfuscator-clusterm"),
				spec: archSpec(ObfClusterMEmbeddedBinaries, d.Arch),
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

// EnsureInstalled — путь к бинарю подсистемы ("obf-phobos" | "obf-clusterm");
// если бинаря нет или он не совпадает с пином, докачивает. Установка
// сериализована: второй параллельный вызов получает отказ.
func (s *Service) EnsureInstalled(ctx context.Context, subsystem string) (string, error) {
	sub, ok := s.subs[strings.TrimSpace(subsystem)]
	if !ok {
		return "", fmt.Errorf("неизвестная подсистема %q: ожидается obf-phobos или obf-clusterm", subsystem)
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

	err := childproc.Install(ctx, s.deps.Downloader, sub.bin, sub.spec.URL, sub.spec.SHA256, sub.spec.Size)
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
	key := sub.spec.SHA256 + "|" + fileFingerprint(sub.bin)

	sub.matchMu.Lock()
	defer sub.matchMu.Unlock()
	if key == sub.matchKey {
		return sub.matchVal
	}
	got, err := sha256File(sub.bin)
	match := err == nil && strings.EqualFold(got, sub.spec.SHA256)
	sub.matchKey, sub.matchVal = key, match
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
