package backup

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestExportRestoreRoundtrip(t *testing.T) {
	root := t.TempDir()
	dataDir := filepath.Join(root, "awg-manager")
	if err := os.MkdirAll(filepath.Join(dataDir, "tunnels"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "tunnels", "awg1.json"), []byte(`{"id":"awg1"}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dataDir, "run"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "run", "app.pid"), []byte("123"), 0o644); err != nil {
		t.Fatal(err)
	}

	var buf bytes.Buffer
	if err := Export(dataDir, "2.16.0", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}

	target := filepath.Join(root, "restored")
	if err := Restore(target, bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatalf("Restore: %v", err)
	}
	if _, err := os.Stat(filepath.Join(target, "settings.json")); err != nil {
		t.Fatalf("settings.json missing: %v", err)
	}
	if _, err := os.Stat(filepath.Join(target, "tunnels", "awg1.json")); err != nil {
		t.Fatalf("tunnel missing: %v", err)
	}
	if _, err := os.Stat(filepath.Join(target, "run", "app.pid")); !os.IsNotExist(err) {
		t.Fatalf("run/ should be skipped, got err=%v", err)
	}
	matches, _ := filepath.Glob(filepath.Join(root, "restored.pre-restore-*"))
	if len(matches) != 0 {
		t.Fatalf("fresh restore should not create pre-restore dir, got %v", matches)
	}

	// Второе восстановление заменяет существующий каталог и откатной копии
	// рядом не оставляет: откат — выгруженный через UI бэкап (#953).
	if err := Restore(target, bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatalf("Restore again: %v", err)
	}
	matches, _ = filepath.Glob(filepath.Join(root, "restored.pre-restore-*"))
	if len(matches) != 0 {
		t.Fatalf("после восстановления осталась откатная копия: %v", matches)
	}
}

func TestValidateStagingRejectsBadArchive(t *testing.T) {
	dir := t.TempDir()
	// Манифест на месте — иначе отказ придёт раньше и про него, а проверяется
	// здесь именно отсутствие settings.json.
	if err := os.WriteFile(filepath.Join(dir, ManifestName), []byte(validManifestJSON), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := validateStaging(dir); err == nil || !strings.Contains(err.Error(), "settings.json") {
		t.Fatalf("expected settings.json error, got %v", err)
	}
}

func TestExtractRejectsPathTraversal(t *testing.T) {
	dest := t.TempDir()
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	tw := tar.NewWriter(gz)
	hdr := &tar.Header{Name: "../escape.txt", Mode: 0o644, Size: 1, Typeflag: tar.TypeReg}
	if err := tw.WriteHeader(hdr); err != nil {
		t.Fatal(err)
	}
	if _, err := tw.Write([]byte("x")); err != nil {
		t.Fatal(err)
	}
	tw.Close()
	gz.Close()

	if err := extractArchive(bytes.NewReader(buf.Bytes()), dest); err == nil {
		t.Fatal("expected path traversal error")
	}
}

// Восстановление ничего не создаёт рядом с каталогом данных и не оставляет
// в нём временного каталога: всё, что после него останется, удалит `rm -rf`
// каталога данных (#953 — отложенная копия переживала удаление пакета).
func TestRestoreLeavesNothingOutsideDataDir(t *testing.T) {
	root := t.TempDir()
	dataDir := filepath.Join(root, "awg-manager")
	if err := os.MkdirAll(dataDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	if err := Export(dataDir, "2.16.3", &buf); err != nil {
		t.Fatal(err)
	}
	if err := Restore(dataDir, bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatal(err)
	}
	entries, err := os.ReadDir(root)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 1 || entries[0].Name() != "awg-manager" {
		t.Fatalf("рядом с каталогом данных что-то осталось: %v", entries)
	}
	if _, err := os.Stat(filepath.Join(dataDir, restoreTmpDir)); !os.IsNotExist(err) {
		t.Fatalf("временный каталог не удалён: %v", err)
	}
}

// Старт демона чистит те же остатки и ничего не трогает в самом каталоге данных.
func TestPruneRestoreLeftovers(t *testing.T) {
	root := t.TempDir()
	dataDir := filepath.Join(root, "awg-manager")
	keep := filepath.Join(dataDir, "settings.json")
	for _, d := range []string{dataDir, filepath.Join(root, "awg-manager.pre-restore-1"), filepath.Join(root, ".awg-manager-restore-1"), filepath.Join(dataDir, restoreTmpDir), filepath.Join(root, "other")} {
		if err := os.MkdirAll(d, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(keep, []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	if n := PruneRestoreLeftovers(dataDir); n != 3 {
		t.Errorf("удалено %d, want 3", n)
	}
	for _, p := range []string{keep, filepath.Join(root, "other")} {
		if _, err := os.Stat(p); err != nil {
			t.Errorf("задето лишнее %s: %v", p, err)
		}
	}
}

// PeekManifest — то, чем UI подписывает «что вы собираетесь восстановить»:
// тип и версия формата плюс версия приложения, снявшего бэкап. Пустой ответ
// показал бы пользователю чужой архив как свой.
func TestPeekManifest_ReadsExportedHeader(t *testing.T) {
	dataDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	if err := Export(dataDir, "9.9.9-fixture", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}

	m, err := PeekManifest(buf.Bytes())
	if err != nil {
		t.Fatalf("PeekManifest: %v", err)
	}
	// Литералы, а не прод-константы: манифест — формат файла, который читают
	// прошлые и будущие сборки, и переименование константы обязано быть
	// осознанным изменением формата, а не молча зелёным тестом.
	if m.Type != "awg-manager-full-backup" {
		t.Errorf("Type = %q, want %q", m.Type, "awg-manager-full-backup")
	}
	if m.Version != 1 {
		t.Errorf("Version = %d, want %d", m.Version, 1)
	}
	if m.AppVersion != "9.9.9-fixture" {
		t.Errorf("AppVersion = %q, want %q", m.AppVersion, "9.9.9-fixture")
	}
}

// Архив без манифеста — чужой tar.gz, а не наш бэкап: отказ обязан быть
// внятным, а не «пустым манифестом с нулевыми полями».
func TestPeekManifest_RejectsArchiveWithoutManifest(t *testing.T) {
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	tw := tar.NewWriter(gz)
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}

	if _, err := PeekManifest(buf.Bytes()); err == nil || !strings.Contains(err.Error(), "manifest not found") {
		t.Fatalf("err = %v, want manifest not found", err)
	}
}

// Маркер post-restore — one-shot: он переводит следующий старт в холодную
// загрузку с восстановленного диска. Не снятый маркер загонял бы демон в
// холодный старт на каждом запуске навсегда.
func TestPostRestoreMarker_ConsumedOnce(t *testing.T) {
	dir := t.TempDir()
	if HasPostRestoreMarker(dir) {
		t.Fatal("маркер есть на чистом каталоге")
	}
	if err := WritePostRestoreMarker(dir); err != nil {
		t.Fatalf("WritePostRestoreMarker: %v", err)
	}
	if !HasPostRestoreMarker(dir) {
		t.Fatal("маркер не виден после записи")
	}
	if !ConsumePostRestoreMarker(dir) {
		t.Fatal("первый Consume не увидел маркер")
	}
	path := filepath.Join(dir, "run", PostRestoreMarkerName)
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatalf("файл маркера остался на диске: err=%v", err)
	}
	if ConsumePostRestoreMarker(dir) {
		t.Fatal("второй Consume отдал true — маркер не одноразовый")
	}
	if HasPostRestoreMarker(dir) {
		t.Fatal("маркер виден после Consume")
	}
}

// tarNames отдаёт имена всех записей архива — проверяем состав по реальному
// выходу Export, а не по предикату shouldSkip.
func tarNames(t *testing.T, archive []byte) []string {
	t.Helper()
	gr, err := gzip.NewReader(bytes.NewReader(archive))
	if err != nil {
		t.Fatalf("gzip: %v", err)
	}
	defer gr.Close()
	var names []string
	tr := tar.NewReader(gr)
	for {
		hdr, err := tr.Next()
		if err == io.EOF {
			return names
		}
		if err != nil {
			t.Fatalf("tar: %v", err)
		}
		names = append(names, hdr.Name)
	}
}

// Секрет устройства и токен RCI в бэкап не едут: архив уходит в поддержку и в облако.
// settings.json проверяется тем же тестом намеренно — иначе shouldSkip,
// отсеивающий вообще всё, оставил бы тест зелёным.
func TestExportSkipsDeviceKey(t *testing.T) {
	dataDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, storage.DeviceKeyFile), bytes.Repeat([]byte("k"), 32), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, storage.RCITokenFile), []byte("tok\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, storage.RCITokenFile+".tmp"), []byte("tok\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := storage.LoadOrCreateInstanceID(dataDir); err != nil {
		t.Fatal(err)
	}

	var buf bytes.Buffer
	if err := Export(dataDir, "2.18.2", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}

	names := tarNames(t, buf.Bytes())
	settingsFound := false
	for _, name := range names {
		if name == storage.DeviceKeyFile || strings.HasPrefix(name, storage.RCITokenFile) || name == storage.InstanceIDFile {
			t.Fatalf("секрет попал в архив: %v", names)
		}
		if name == "settings.json" {
			settingsFound = true
		}
	}
	if !settingsFound {
		t.Fatalf("settings.json не попал в архив: %v", names)
	}
}

func TestExportSkipsMasqueRuntimeConfigs(t *testing.T) {
	dataDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, rel := range []string{"run/usque/masque-1.json", "usque-runtime/masque-legacy.json"} {
		full := filepath.Join(dataDir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(`{"private_key":"secret","access_token":"tok"}`), 0o600); err != nil {
			t.Fatal(err)
		}
	}

	var buf bytes.Buffer
	if err := Export(dataDir, "2.22.0", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}

	names := tarNames(t, buf.Bytes())
	settingsFound := false
	for _, name := range names {
		if strings.HasPrefix(name, "run/") || strings.HasPrefix(name, "usque-runtime/") {
			t.Fatalf("runtime-конфиг MASQUE с секретами попал в архив: %v", names)
		}
		if name == "settings.json" {
			settingsFound = true
		}
	}
	if !settingsFound {
		t.Fatalf("settings.json не попал в архив: %v", names)
	}
}

// Журнал и копия переезда на пакет firc в бэкап не едут и восстановлением не
// трогаются: журнал описывает пакеты в /opt, которых архив не несёт, а копия
// хранит hwid и ссылки подписок.
func TestExportRestore_SkipsFircMigration(t *testing.T) {
	dataDir := filepath.Join(t.TempDir(), filepath.Base(filepath.Dir(fircmigrate.JournalPath)))
	journal := filepath.Join(dataDir, filepath.Base(fircmigrate.JournalPath))
	hwid := filepath.Join(dataDir, filepath.Base(fircmigrate.CopiesDir), "20261202T000000Z", "hwid")
	if err := os.MkdirAll(filepath.Dir(hwid), 0o700); err != nil {
		t.Fatal(err)
	}
	for p, body := range map[string]string{
		filepath.Join(dataDir, "settings.json"): `{"schemaVersion":42}`,
		journal:                                 `{"phase":"fetch"}`,
		hwid:                                    "device",
	} {
		if err := os.WriteFile(p, []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	var buf bytes.Buffer
	if err := Export(dataDir, "2.18.2", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}
	names := tarNames(t, buf.Bytes())
	for _, name := range names {
		if strings.HasPrefix(name, "firc-migration") {
			t.Fatalf("переезд firc попал в архив: %v", names)
		}
	}
	if err := os.WriteFile(journal, []byte(`{"phase":"done"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := Restore(dataDir, bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatalf("Restore: %v", err)
	}
	if b, err := os.ReadFile(journal); err != nil || string(b) != `{"phase":"done"}` {
		t.Fatalf("журнал после восстановления: %q, %v", b, err)
	}
	if _, err := os.Stat(hwid); err != nil {
		t.Fatalf("копия после восстановления: %v", err)
	}
}

// Восстановление в каталог, где секрета не было: сохранять нечего, и это не
// повод уронить восстановление.
func TestRestoreWithoutDeviceKeySucceeds(t *testing.T) {
	root := t.TempDir()
	source := filepath.Join(root, "source")
	if err := os.MkdirAll(source, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(source, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	if err := Export(source, "2.18.2", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}

	target := filepath.Join(root, "awg-manager")
	if err := os.MkdirAll(target, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(target, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}

	if err := Restore(target, bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatalf("Restore: %v", err)
	}
	if _, err := os.Stat(filepath.Join(target, "settings.json")); err != nil {
		t.Fatalf("данные не восстановлены: %v", err)
	}
	if _, err := os.Stat(filepath.Join(target, storage.DeviceKeyFile)); !os.IsNotExist(err) {
		t.Fatalf("секрет взялся из ниоткуда: %v", err)
	}
}

// forgedArchive собирает tar.gz руками — так, как его собрал бы отправитель
// чужого бэкапа. Через Export такой архив не получить: Export секрет не
// кладёт, и проверять обратное направление нечем.
func forgedArchive(t *testing.T, files map[string]string) []byte {
	t.Helper()
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	tw := tar.NewWriter(gz)
	for name, body := range files {
		hdr := &tar.Header{Name: name, Mode: 0o644, Size: int64(len(body)), Typeflag: tar.TypeReg}
		if err := tw.WriteHeader(hdr); err != nil {
			t.Fatalf("WriteHeader %s: %v", name, err)
		}
		if _, err := tw.Write([]byte(body)); err != nil {
			t.Fatalf("Write %s: %v", name, err)
		}
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// validManifestJSON — манифест ровно того вида, что кладёт Export. Литералы,
// а не прод-константы: подделыватель архива берёт манифест из настоящего
// бэкапа, и переименование константы не должно молча чинить такой тест.
const validManifestJSON = `{"version":1,"type":"awg-manager-full-backup"}`

// Секрет устройства не приезжает ИЗ архива: файл, который принципиально не
// кладут в бэкап, принципиально же нельзя из бэкапа и доставать. Иначе
// «вот готовый бэкап, восстановите у себя» отдаёт автору архива секрет
// устройства, а с ним — всё, что пользователь потом зашифрует.
func TestRestoreIgnoresDeviceKeyFromArchive(t *testing.T) {
	foreign := strings.Repeat("A", 32)
	archive := forgedArchive(t, map[string]string{
		ManifestName:           validManifestJSON,
		"settings.json":        `{"schemaVersion":42}`,
		storage.DeviceKeyFile:  foreign,
		storage.InstanceIDFile: strings.Repeat("f", 32),
	})

	// Свежая установка: каталога данных ещё нет (первый запуск, переезд,
	// после opkg remove). Переносить нечего — значит в каталоге не должно
	// оказаться и архивного секрета.
	t.Run("каталога данных не было", func(t *testing.T) {
		root := t.TempDir()
		dataDir := filepath.Join(root, "awg-manager")
		if err := Restore(dataDir, bytes.NewReader(archive)); err != nil {
			t.Fatalf("Restore: %v", err)
		}
		if _, err := os.Stat(filepath.Join(dataDir, "settings.json")); err != nil {
			t.Fatalf("данные не восстановлены: %v", err)
		}
		if _, err := os.Stat(filepath.Join(dataDir, storage.DeviceKeyFile)); !os.IsNotExist(err) {
			t.Fatalf("секрет из чужого архива приехал: err=%v", err)
		}
		if _, err := os.Stat(filepath.Join(dataDir, storage.InstanceIDFile)); !os.IsNotExist(err) {
			t.Fatalf("ID установки из чужого архива приехал: err=%v", err)
		}
	})

	// Свой секрет уже есть: он обязан пережить восстановление байт в байт,
	// а не быть подменённым архивным.
	t.Run("свой секрет уже был", func(t *testing.T) {
		root := t.TempDir()
		dataDir := filepath.Join(root, "awg-manager")
		if err := os.MkdirAll(dataDir, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
			t.Fatal(err)
		}
		own := bytes.Repeat([]byte("o"), 32)
		if err := os.WriteFile(filepath.Join(dataDir, storage.DeviceKeyFile), own, 0o600); err != nil {
			t.Fatal(err)
		}
		ownID, err := storage.LoadOrCreateInstanceID(dataDir)
		if err != nil {
			t.Fatal(err)
		}

		if err := Restore(dataDir, bytes.NewReader(archive)); err != nil {
			t.Fatalf("Restore: %v", err)
		}

		after, err := os.ReadFile(filepath.Join(dataDir, storage.DeviceKeyFile))
		if err != nil {
			t.Fatalf("свой секрет пропал: %v", err)
		}
		if !bytes.Equal(after, own) {
			t.Fatalf("секрет подменён архивным (архивный=%v)", bytes.Equal(after, []byte(foreign)))
		}
		if id, err := storage.LoadOrCreateInstanceID(dataDir); err != nil || id != ownID {
			t.Fatalf("свой ID установки не пережил восстановление: %q → %q (%v)", ownID, id, err)
		}
	})
}

// Карантинная копия секрета (.device-key.corrupt, куда QuarantineCorrupt
// уносит файл негодной длины) несёт настоящий секрет и в архив не едет.
// settings.json проверяется тем же тестом намеренно: без этого shouldSkip,
// отсеивающий вообще всё, оставил бы тест зелёным.
func TestExportSkipsQuarantinedDeviceKey(t *testing.T) {
	dataDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dataDir, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	corrupt := storage.DeviceKeyFile + ".corrupt"
	if err := os.WriteFile(filepath.Join(dataDir, corrupt), []byte(strings.Repeat("K", 33)), 0o600); err != nil {
		t.Fatal(err)
	}

	var buf bytes.Buffer
	if err := Export(dataDir, "2.18.2", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}

	names := tarNames(t, buf.Bytes())
	settingsFound := false
	for _, name := range names {
		if name == corrupt {
			t.Fatalf("карантинная копия секрета попала в архив: %v", names)
		}
		if name == "settings.json" {
			settingsFound = true
		}
	}
	if !settingsFound {
		t.Fatalf("settings.json не попал в архив: %v", names)
	}
}

// Ведущий слэш обходил фильтр распаковки целиком: filepath.Clean оставляет
// "/.device-key" как есть, shouldSkip сравнивает с относительными именами и не
// срабатывает, а filepath.Join(destDir, "/.device-key") кладёт файл ровно
// туда, куда его и хотели положить. Тем же путём проходило всё прочее
// отсеиваемое — run/, locks/, .lock. Проверяется на реальном пути (Restore),
// а не на extractArchive: обходили именно восстановление.
func TestRestoreRejectsAbsoluteNamesInArchive(t *testing.T) {
	cases := map[string]string{
		"секрет устройства": "/" + storage.DeviceKeyFile,
		"рантайм-каталог":   "/run/x",
		"корень архива":     ".",
	}
	for title, name := range cases {
		t.Run(title, func(t *testing.T) {
			archive := forgedArchive(t, map[string]string{
				ManifestName:    validManifestJSON,
				"settings.json": `{"schemaVersion":42}`,
				name:            strings.Repeat("B", 32),
			})
			root := t.TempDir()
			dataDir := filepath.Join(root, "awg-manager")

			err := Restore(dataDir, bytes.NewReader(archive))
			if err == nil {
				t.Fatalf("архив с записью %q принят", name)
			}
			// Только для абсолютных имён: имя корня (".") содержится в любом
			// пути, и проверка «не пересказывает» на нём ловила бы точку в
			// тексте сообщения, а не пересказ архива.
			if strings.HasPrefix(name, "/") && strings.Contains(err.Error(), name) {
				t.Errorf("ошибка пересказывает содержимое архива: %v", err)
			}
			if _, err := os.Stat(dataDir); !os.IsNotExist(err) {
				t.Fatalf("каталог данных создан отвергнутым архивом: err=%v", err)
			}
		})
	}
}

func mustRead(t *testing.T, path string) []byte {
	t.Helper()
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("чтение %s: %v", path, err)
	}
	return raw
}

// Тип и версия архива — то немногое, что отличает наш бэкап от чужого tar.gz
// до распаковки настроек. Манифест кладёт сам Export с самой первой версии
// фичи, поэтому его отсутствие — не совместимость, а подлог или чужой файл.
func TestRestoreRejectsBadManifest(t *testing.T) {
	cases := map[string]struct {
		files map[string]string
		want  string
	}{
		"чужой тип": {
			files: map[string]string{
				ManifestName:    `{"version":1,"type":"some-other-tool-backup"}`,
				"settings.json": `{"schemaVersion":42}`,
			},
			want: "тип архива",
		},
		"версия из будущего": {
			files: map[string]string{
				ManifestName:    `{"version":2,"type":"awg-manager-full-backup"}`,
				"settings.json": `{"schemaVersion":42}`,
			},
			want: "версия архива",
		},
		"пустой манифест": {
			files: map[string]string{
				ManifestName:    `{}`,
				"settings.json": `{"schemaVersion":42}`,
			},
			want: "тип архива",
		},
		"без манифеста": {
			files: map[string]string{
				"settings.json": `{"schemaVersion":42}`,
			},
			want: ManifestName,
		},
	}
	for title, tc := range cases {
		t.Run(title, func(t *testing.T) {
			root := t.TempDir()
			dataDir := filepath.Join(root, "awg-manager")
			err := Restore(dataDir, bytes.NewReader(forgedArchive(t, tc.files)))
			if err == nil {
				t.Fatal("архив принят")
			}
			if !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("err = %v, ждали упоминание %q", err, tc.want)
			}
			if _, err := os.Stat(dataDir); !os.IsNotExist(err) {
				t.Fatalf("каталог данных создан отвергнутым архивом: err=%v", err)
			}
		})
	}
}

// Архив, снятый нашим же Export, обязан проходить те же проверки — иначе
// «отказ по умолчанию» закрывает и нормальный путь.
func TestRestoreAcceptsOwnExport(t *testing.T) {
	root := t.TempDir()
	source := filepath.Join(root, "source")
	if err := os.MkdirAll(source, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(source, "settings.json"), []byte(`{"schemaVersion":42}`), 0o644); err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	if err := Export(source, "2.18.2", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}
	if err := Restore(filepath.Join(root, "awg-manager"), bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatalf("Restore своего же архива: %v", err)
	}
}

// Отсеиваемое имя, использованное как каталог: на выгрузке весь такой
// подкаталог отрезает filepath.SkipDir, а при распаковке предикат смотрел
// только на имя целиком. Так из чужого архива в каталоге данных появлялся
// КАТАЛОГ ".device-key" — свой секрет после этого не прочитать и не записать,
// то есть ключ подписки терялся навсегда.
func TestRestoreSkipsFilteredNamesUsedAsDirectories(t *testing.T) {
	for _, name := range []string{
		storage.DeviceKeyFile + "/x",
		"settings.json.lock/x",
		"tunnels.tmp/x",
		// Отсеиваемое имя глубже первого уровня: все случаи выше ловятся и
		// проверкой одного лишь верхнего сегмента, а предикат обязан
		// смотреть на ВСЕХ предков. Верхний сегмент ("tunnels") здесь —
		// обычный каталог данных, и появиться он может только вместе с
		// распакованной записью.
		"tunnels/awg1.json.tmp/x",
	} {
		t.Run(name, func(t *testing.T) {
			archive := forgedArchive(t, map[string]string{
				ManifestName:    validManifestJSON,
				"settings.json": `{"schemaVersion":42}`,
				name:            "payload",
			})
			root := t.TempDir()
			dataDir := filepath.Join(root, "awg-manager")
			if err := Restore(dataDir, bytes.NewReader(archive)); err != nil {
				t.Fatalf("Restore: %v", err)
			}
			top := strings.SplitN(name, "/", 2)[0]
			if _, err := os.Stat(filepath.Join(dataDir, top)); !os.IsNotExist(err) {
				t.Fatalf("%q приехал из архива: err=%v", top, err)
			}
		})
	}
}

// Т3. settings.json, присланный КАТАЛОГОМ, — не резервная копия. Запись вида
// "settings.json/x" проходила проверку «путь существует», приезжала в каталог
// данных, и дальше SettingsStore.Load получал EISDIR — не IsNotExist, — то
// есть панель не поднималась вовсе. Тот же класс, что каталог ".device-key".
func TestRestoreRejectsSettingsAsDirectory(t *testing.T) {
	archive := forgedArchive(t, map[string]string{
		ManifestName:      validManifestJSON,
		"settings.json/x": `{"schemaVersion":42}`,
	})
	root := t.TempDir()
	dataDir := filepath.Join(root, "awg-manager")

	err := Restore(dataDir, bytes.NewReader(archive))
	if err == nil {
		t.Fatal("архив с каталогом вместо settings.json принят")
	}
	if !errors.Is(err, errNotOurArchive) {
		t.Fatalf("err = %v, ждали отказ «не наш архив»", err)
	}
	if _, err := os.Stat(dataDir); !os.IsNotExist(err) {
		t.Fatalf("каталог данных создан отвергнутым архивом: err=%v", err)
	}
}

// #953: модули ядра и бинарь sing-box собраны под конкретное железо — в архив
// не едут, иначе бэкап с другого роутера сажает чужой модуль.
func TestExportSkipsHardwareBound(t *testing.T) {
	dataDir := t.TempDir()
	for name, body := range map[string]string{
		"settings.json":              `{"schemaVersion":42}`,
		"modules/amneziawg.ko":       "ko",
		"modules/amneziawg.model":    "KN-1811",
		"singbox/sing-box":           "elf",
		"singbox/sing-box.meta.json": `{"version":"x"}`,
		"singbox/config.d/20.json":   `{}`,
	} {
		p := filepath.Join(dataDir, name)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	var buf bytes.Buffer
	if err := Export(dataDir, "2.19.9", &buf); err != nil {
		t.Fatalf("Export: %v", err)
	}
	names := strings.Join(tarNames(t, buf.Bytes()), " ")
	for _, bad := range []string{"modules", "singbox/sing-box ", "sing-box.meta.json"} {
		if strings.Contains(names+" ", bad) {
			t.Errorf("в архиве %q: %s", bad, names)
		}
	}
	if !strings.Contains(names, "singbox/config.d/20.json") {
		t.Errorf("конфиг sing-box обязан остаться в архиве: %s", names)
	}
}

// Бэкап старой версии уже несёт чужой модуль: при восстановлении он
// отбрасывается, а на роутере остаются свои модуль и бинарь sing-box.
func TestRestoreKeepsOwnHardwareBound(t *testing.T) {
	archive := forgedArchive(t, map[string]string{
		ManifestName:              validManifestJSON,
		"settings.json":           `{"schemaVersion":42}`,
		"modules/amneziawg.ko":    "foreign-ko",
		"modules/amneziawg.model": "KN-1811",
		"singbox/sing-box":        "foreign-elf",
	})
	root := t.TempDir()
	dataDir := filepath.Join(root, "awg-manager")
	for name, body := range map[string]string{
		"settings.json":           `{"schemaVersion":42}`,
		"modules/amneziawg.ko":    "own-ko",
		"modules/amneziawg.model": "KN-4210",
		"singbox/sing-box":        "own-elf",
	} {
		p := filepath.Join(dataDir, name)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := Restore(dataDir, bytes.NewReader(archive)); err != nil {
		t.Fatalf("Restore: %v", err)
	}
	for name, want := range map[string]string{
		"settings.json":           `{"schemaVersion":42}`,
		"modules/amneziawg.ko":    "own-ko",
		"modules/amneziawg.model": "KN-4210",
		"singbox/sing-box":        "own-elf",
	} {
		if got := string(mustRead(t, filepath.Join(dataDir, name))); got != want {
			t.Errorf("%s = %q, want %q", name, got, want)
		}
	}
}

// Восстановление на месте: то, что появилось после бэкапа, уходит; вложенный
// каталог с оставляемым (singbox/ с бинарём) сливается — его конфиги
// заменяются архивными, бинарь и run/ остаются.
func TestRestoreReplacesInPlace(t *testing.T) {
	root := t.TempDir()
	dataDir := filepath.Join(root, "awg-manager")
	write := func(files map[string]string) {
		for name, body := range files {
			p := filepath.Join(dataDir, name)
			if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
				t.Fatal(err)
			}
		}
	}
	write(map[string]string{
		"settings.json":            `{"schemaVersion":42}`,
		"tunnels/awg1.json":        `{"id":"awg1"}`,
		"singbox/config.d/20.json": `{"archived":true}`,
	})
	var buf bytes.Buffer
	if err := Export(dataDir, "2.19.9", &buf); err != nil {
		t.Fatal(err)
	}
	write(map[string]string{
		"tunnels/awg2.json":        `{"id":"awg2"}`,
		"singbox/config.d/20.json": `{"edited":true}`,
		"singbox/config.d/30.json": `{}`,
		"singbox/sing-box":         "elf",
		"run/x.pid":                "1",
	})
	if err := Restore(dataDir, bytes.NewReader(buf.Bytes())); err != nil {
		t.Fatalf("Restore: %v", err)
	}
	for name, want := range map[string]string{
		"tunnels/awg1.json":        `{"id":"awg1"}`,
		"singbox/config.d/20.json": `{"archived":true}`,
		"singbox/sing-box":         "elf",
		"run/x.pid":                "1",
	} {
		if got := string(mustRead(t, filepath.Join(dataDir, name))); got != want {
			t.Errorf("%s = %q, want %q", name, got, want)
		}
	}
	for _, gone := range []string{"tunnels/awg2.json", "singbox/config.d/30.json", ManifestName} {
		if _, err := os.Stat(filepath.Join(dataDir, gone)); !os.IsNotExist(err) {
			t.Errorf("%s должен исчезнуть: %v", gone, err)
		}
	}
}

// Остаток прерванного восстановления в архив не уезжает.
func TestExportSkipsRestoreTmp(t *testing.T) {
	dataDir := t.TempDir()
	for name, body := range map[string]string{"settings.json": "{}", restoreTmpDir + "/settings.json": "{}"} {
		p := filepath.Join(dataDir, name)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	var buf bytes.Buffer
	if err := Export(dataDir, "2.19.9", &buf); err != nil {
		t.Fatal(err)
	}
	if names := strings.Join(tarNames(t, buf.Bytes()), " "); strings.Contains(names, restoreTmpDir) {
		t.Errorf("временный каталог в архиве: %s", names)
	}
}

// forgedTar — архив из заголовков как есть: режим, тип, имя задаёт тест.
func forgedTar(t *testing.T, hdrs []tar.Header, bodies []string) []byte {
	t.Helper()
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	tw := tar.NewWriter(gz)
	for i := range hdrs {
		h := hdrs[i]
		h.Size = int64(len(bodies[i]))
		if err := tw.WriteHeader(&h); err != nil {
			t.Fatalf("WriteHeader %s: %v", h.Name, err)
		}
		if _, err := tw.Write([]byte(bodies[i])); err != nil {
			t.Fatal(err)
		}
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// F206: права восстановленных файлов свои — только владелец; режим из
// заголовка чужого архива (0777) не переносится. Бит исполнения — да (наши
// скрипты в каталоге данных).
func TestRestore_FilePermsAreOurs(t *testing.T) {
	archive := forgedTar(t, []tar.Header{
		{Name: ManifestName, Mode: 0o644, Typeflag: tar.TypeReg},
		{Name: "settings.json", Mode: 0o777 &^ 0o111, Typeflag: tar.TypeReg},
		{Name: "singbox/awgm-ctclean6.sh", Mode: 0o777, Typeflag: tar.TypeReg},
	}, []string{validManifestJSON, `{"schemaVersion":42}`, "#!/bin/sh\n"})
	dataDir := filepath.Join(t.TempDir(), "awg-manager")
	if err := Restore(dataDir, bytes.NewReader(archive)); err != nil {
		t.Fatalf("Restore: %v", err)
	}
	for name, want := range map[string]os.FileMode{
		"settings.json":            0o600,
		"singbox/awgm-ctclean6.sh": 0o700,
	} {
		st, err := os.Stat(filepath.Join(dataDir, name))
		if err != nil {
			t.Fatal(err)
		}
		if got := st.Mode().Perm(); got != want {
			t.Errorf("%s: права %o, ждали %o", name, got, want)
		}
	}
}

// F212: каталог под именем файла состояния — подлог; ломал бы .bak настроек и
// McpKeyStore навсегда. И явной записью-каталогом, и как родитель файла.
func TestRestore_RejectsStateFileNamedDirectories(t *testing.T) {
	for _, tc := range []struct {
		name string
		hdr  tar.Header
	}{
		{"явный каталог .bak", tar.Header{Name: "settings.json.bak/", Mode: 0o755, Typeflag: tar.TypeDir}},
		{"родитель файла", tar.Header{Name: "mcp_keys.json/x", Mode: 0o644, Typeflag: tar.TypeReg}},
		{"вложенный .conf", tar.Header{Name: "tunnels/awg10.conf/x", Mode: 0o644, Typeflag: tar.TypeReg}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			archive := forgedTar(t, []tar.Header{
				{Name: ManifestName, Mode: 0o644, Typeflag: tar.TypeReg},
				{Name: "settings.json", Mode: 0o644, Typeflag: tar.TypeReg},
				tc.hdr,
			}, []string{validManifestJSON, `{"schemaVersion":42}`, ""})
			dataDir := filepath.Join(t.TempDir(), "awg-manager")
			if err := Restore(dataDir, bytes.NewReader(archive)); !errors.Is(err, errNotOurArchive) {
				t.Fatalf("err = %v, ждали отказ «не наш архив»", err)
			}
		})
	}
}

// F207: отказ не цитирует присланное имя или тип — это произвольная строка из
// чужого архива, а текст уходит в ответ API и журнал.
func TestRestore_ErrorsDoNotQuoteArchiveInput(t *testing.T) {
	const marker = "ZZZ-attacker-controlled"
	for _, files := range []map[string]string{
		{ManifestName: validManifestJSON, "../" + marker: "x"},
		{ManifestName: `{"version":1,"type":"` + marker + `"}`, "settings.json": "{}"},
	} {
		err := Restore(filepath.Join(t.TempDir(), "d"), bytes.NewReader(forgedArchive(t, files)))
		if err == nil {
			t.Fatal("подложный архив принят")
		}
		if strings.Contains(err.Error(), marker) {
			t.Fatalf("отказ цитирует вход: %v", err)
		}
	}
}

// F249: временные файлы атомарной записи в бэкап не едут.
func TestShouldSkip_AtomicTempFiles(t *testing.T) {
	for rel, want := range map[string]bool{
		"settings.json.tmp.123456789":         true,
		"tunnels/awg10.json.tmp.42":           true,
		"geo/list.dat.tmp.1234.17000000000":   true,
		"singbox/sing-box.tmp.tmp-1700000000": true,
		"settings.json":                       false,
		"notes.tmp.txt":                       false,
	} {
		if got := shouldSkip(rel); got != want {
			t.Errorf("shouldSkip(%q) = %v, ждали %v", rel, got, want)
		}
	}
}

// F655: обычный файл архива на месте каталога данных (tunnels, singbox/
// config.d) — подлог, обратный F212: владелец каталога падал бы на MkdirAll
// с ENOTDIR при каждой записи. Данные при отказе не тронуты.
func TestRestore_RejectsFileOverLiveDirectory(t *testing.T) {
	for _, name := range []string{"tunnels", "singbox/config.d"} {
		t.Run(name, func(t *testing.T) {
			dataDir := filepath.Join(t.TempDir(), "awg-manager")
			if err := os.MkdirAll(filepath.Join(dataDir, name), 0o755); err != nil {
				t.Fatal(err)
			}
			archive := forgedTar(t, []tar.Header{
				{Name: ManifestName, Mode: 0o644, Typeflag: tar.TypeReg},
				{Name: "settings.json", Mode: 0o644, Typeflag: tar.TypeReg},
				{Name: name, Mode: 0o644, Typeflag: tar.TypeReg},
			}, []string{validManifestJSON, `{"schemaVersion":42}`, "x"})
			if err := Restore(dataDir, bytes.NewReader(archive)); !errors.Is(err, errNotOurArchive) {
				t.Fatalf("err = %v, ждали отказ «не наш архив»", err)
			}
			if info, err := os.Stat(filepath.Join(dataDir, name)); err != nil || !info.IsDir() {
				t.Fatalf("каталог %s испорчен отказанным восстановлением: %v", name, err)
			}
		})
	}
}

// Выгрузка ждёт идущего восстановления — один замок (F457).
func TestExport_WaitsForRestore(t *testing.T) {
	dir := t.TempDir()
	restoreMu.Lock()
	done := make(chan error, 1)
	go func() { done <- Export(dir, "test", io.Discard) }()
	select {
	case <-done:
		restoreMu.Unlock()
		t.Fatal("выгрузка прошла посреди восстановления")
	case <-time.After(100 * time.Millisecond):
	}
	restoreMu.Unlock()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}

func TestEmptyDataDirRejected(t *testing.T) {
	cwd := t.TempDir()
	t.Chdir(cwd)

	sentinel := filepath.Join(cwd, "keep.txt")
	if err := os.WriteFile(sentinel, []byte("keep"), 0o600); err != nil {
		t.Fatal(err)
	}

	for _, dir := range []string{"", "   "} {
		if err := CheckDataDir(dir); err == nil {
			t.Errorf("CheckDataDir(%q) = nil, want error", dir)
		}
		if err := Export(dir, "1.0.0", io.Discard); err == nil {
			t.Errorf("Export(%q) = nil, want error", dir)
		}

		archive := forgedArchive(t, map[string]string{
			ManifestName:    validManifestJSON,
			"settings.json": `{"schemaVersion":42}`,
		})
		if err := Restore(dir, bytes.NewReader(archive)); err == nil {
			t.Errorf("Restore(%q) = nil, want error", dir)
		}
		if _, err := os.Stat(sentinel); err != nil {
			t.Fatalf("Restore(%q) modified working directory: %v", dir, err)
		}
	}

	leftover := filepath.Join(cwd, restoreTmpDir)
	if err := os.MkdirAll(leftover, 0o755); err != nil {
		t.Fatal(err)
	}
	if n := PruneRestoreLeftovers(""); n != 0 {
		t.Errorf("PruneRestoreLeftovers(\"\") = %d, want 0", n)
	}
	if _, err := os.Stat(leftover); err != nil {
		t.Fatalf("PruneRestoreLeftovers(\"\") removed directory in cwd: %v", err)
	}
}
