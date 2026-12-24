package fircpkg

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// newRoot — корень установки с пустым каталогом opkg.
func newRoot(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	if err := os.MkdirAll(filepath.Join(root, opkgInfoDir), 0o755); err != nil {
		t.Fatal(err)
	}
	return root
}

func writeFile(t *testing.T, root, p, content string) {
	t.Helper()
	full := filepath.Join(root, p)
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func writeInfo(t *testing.T, root, name, content string) {
	t.Helper()
	writeFile(t, root, filepath.Join(opkgInfoDir, name), content)
}

func setMinVersion(t *testing.T, v string) {
	t.Helper()
	old := MinVersion
	MinVersion = v
	t.Cleanup(func() { MinVersion = old })
}

func detect(t *testing.T, root string) Info {
	t.Helper()
	info, err := NewDetector(root).Detect()
	if err != nil {
		t.Fatalf("Detect: %v", err)
	}
	return info
}

func TestDetect_Absent(t *testing.T) {
	t.Parallel()
	root := newRoot(t)
	writeInfo(t, root, "curl.list", "/opt/bin/curl\n")
	if got := detect(t, root); got.State != StateAbsent {
		t.Fatalf("State = %q, want absent", got.State)
	}
}

func TestDetect_LegacyByPackage(t *testing.T) {
	t.Parallel()
	for _, pkg := range []string{"awgm-route", "awg-firc-runtime"} {
		t.Run(pkg, func(t *testing.T) {
			t.Parallel()
			root := newRoot(t)
			writeInfo(t, root, pkg+".list", "/opt/sbin/fircd\t0755\n")
			writeFile(t, root, "/opt/sbin/fircd", "bin")
			if got := detect(t, root); got.State != StateLegacy {
				t.Fatalf("State = %q, want legacy", got.State)
			}
		})
	}
}

func TestDetect_LegacyByPanelOwnedSbin(t *testing.T) {
	t.Parallel()
	root := newRoot(t)
	// Новый opkg дописывает режим файла через табуляцию.
	writeInfo(t, root, "awg-manager.list", "/opt/bin/awg-manager\t0755\n/opt/sbin/fircd\t0755\n")
	writeFile(t, root, "/opt/sbin/fircd", "bin")
	if got := detect(t, root); got.State != StateLegacy {
		t.Fatalf("State = %q, want legacy", got.State)
	}
}

func TestDetect_Ready(t *testing.T) {
	setMinVersion(t, "0.9.0")
	root := newRoot(t)
	writeInfo(t, root, "firc.list", "/opt/sbin/fircd\t0755\n")
	writeInfo(t, root, "firc.control", "Package: firc\nVersion: 0.9.0-1\nArchitecture: mipsel-3.4\n")
	writeFile(t, root, "/opt/sbin/fircd", "bin")
	got := detect(t, root)
	if got.State != StateReady || got.Version != "0.9.0-1" {
		t.Fatalf("got %+v, want ready 0.9.0-1", got)
	}
}

func TestDetect_UnsupportedOlder(t *testing.T) {
	setMinVersion(t, "0.9.0")
	root := newRoot(t)
	writeInfo(t, root, "firc.list", "/opt/sbin/fircd\t0755\n")
	writeInfo(t, root, "firc.control", "Package: firc\nVersion: 0.8.5-1\n")
	got := detect(t, root)
	if got.State != StateUnsupported || got.Version != "0.8.5-1" {
		t.Fatalf("got %+v, want unsupported 0.8.5-1", got)
	}
	if !strings.Contains(got.Reason, "0.8.5-1") || !strings.Contains(got.Reason, "0.9.0") {
		t.Fatalf("Reason %q must name both versions", got.Reason)
	}
}

func TestDetect_UnsupportedBinaryWithoutPackage(t *testing.T) {
	t.Parallel()
	root := newRoot(t)
	writeFile(t, root, "/opt/bin/fircd", "bin")
	got := detect(t, root)
	if got.State != StateUnsupported || got.Reason == "" {
		t.Fatalf("got %+v, want unsupported with reason", got)
	}
}

func TestDetect_UnreadableInfoDirIsError(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	// Файл на месте каталога: ReadDir падает и под root, в отличие от chmod 000.
	writeFile(t, root, opkgInfoDir, "")
	if info, err := NewDetector(root).Detect(); err == nil {
		t.Fatalf("Detect = %+v, nil; want error", info)
	}
}

func TestDetect_CacheInvalidatedByInfoDirMtime(t *testing.T) {
	t.Parallel()
	root := newRoot(t)
	infoDir := filepath.Join(root, opkgInfoDir)
	// Имя той же длины: переименование не меняет размер каталога ни на одной ФС
	// (btrfs считает размер по длинам имён), меняется только отметка времени.
	writeInfo(t, root, "awgm-route.lisx", "/opt/sbin/fircd\n")
	old := time.Now().Add(-time.Hour)
	if err := os.Chtimes(infoDir, old, old); err != nil {
		t.Fatal(err)
	}
	d := NewDetector(root)
	mustDetect := func() State {
		t.Helper()
		info, err := d.Detect()
		if err != nil {
			t.Fatal(err)
		}
		return info.State
	}
	if got := mustDetect(); got != StateAbsent {
		t.Fatalf("State = %q, want absent", got)
	}

	// Список появился, отметка каталога прежняя — ответ из кэша.
	if err := os.Rename(filepath.Join(infoDir, "awgm-route.lisx"), filepath.Join(infoDir, "awgm-route.list")); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(infoDir, old, old); err != nil {
		t.Fatal(err)
	}
	if got := mustDetect(); got != StateAbsent {
		t.Fatalf("State = %q, want cached absent", got)
	}

	newer := old.Add(time.Minute)
	if err := os.Chtimes(infoDir, newer, newer); err != nil {
		t.Fatal(err)
	}
	if got := mustDetect(); got != StateLegacy {
		t.Fatalf("State = %q, want legacy after mtime change", got)
	}
}

// I-1, раунд 3: пакета firc нет, а в /opt/etc/firc лежат файлы прежнего
// рантайма (его снимала прежняя панель) — это legacy: их переводит обычный
// переезд, «Установить» поверх них недоступна.
// legacyGroupsYAML — groups.yaml в том виде, как его пишут и прежняя панель, и
// mt-c (золотая фикстура конвертера: testdata/legacy/groups.yaml).
const legacyGroupsYAML = "configVersion: 0.7.0\ngroups: []\n"

func TestDetect_LegacyByLeftoverFiles(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name  string
		files map[string]string
		want  State
	}{
		{"configVersion in tunnels.yaml", map[string]string{"tunnels.yaml": "configVersion: 1\ntunnels: []\n"}, StateLegacy},
		{"mt-c files", map[string]string{"tunnels.yaml": "tunnels: []\n", "firc.conf": "app: {}\n"}, StateAbsent},
		// Прежняя панель и mt-c пишут groups.yaml одинаково (configVersion 0.7.0,
		// N5-1): признак — одиночный awgm-ext.json (решение владельца 07.12, вариант A).
		{"awgm-ext.json alone", map[string]string{"awgm-ext.json": "{}"}, StateLegacy},
		// N5-1: прежняя панель без прокси-туннелей — tunnels.yaml нет.
		{"old panel without tunnels.yaml", map[string]string{
			"firc.conf": "app: {}\n", "groups.yaml": legacyGroupsYAML, "awgm-ext.json": "{}",
		}, StateLegacy},
		{"awgm-ext.json + configVersion tunnels", map[string]string{"awgm-ext.json": "{}", "tunnels.yaml": "configVersion: 0.7.0\ntunnels: []\n", "groups.yaml": legacyGroupsYAML}, StateLegacy},
		// R3-4: устаревший ext рядом с файлами mt-c — legacy, но переезд только по кнопке.
		{"stale awgm-ext.json next to mt-c files", map[string]string{
			"awgm-ext.json": "{}", "tunnels.yaml": "tunnels: []\n", "groups.yaml": legacyGroupsYAML,
		}, StateLegacy},
	} {
		t.Run(tc.name, func(t *testing.T) {
			root := newRoot(t)
			for name, body := range tc.files {
				writeFile(t, root, filepath.Join(fircConfDir, name), body)
			}
			if got := detect(t, root); got.State != tc.want {
				t.Fatalf("State = %q, want %q", got.State, tc.want)
			}
		})
	}
	// R3-4: признаки по файлам действуют, пока переезд ни разу не доходил до конца.
	t.Run("ignored after finished migration", func(t *testing.T) {
		root := newRoot(t)
		writeFile(t, root, filepath.Join(fircConfDir, "awgm-ext.json"), "{}")
		writeFile(t, root, filepath.Join(fircConfDir, "groups.yaml"), legacyGroupsYAML)
		migrated := false
		d := NewDetector(root)
		d.SetMigrated(func() bool { return migrated })
		if got, err := d.Detect(); err != nil || got.State != StateLegacy {
			t.Fatalf("до переезда: %+v %v", got, err)
		}
		migrated = true
		if got, err := d.Detect(); err != nil || got.State != StateAbsent {
			t.Fatalf("после переезда: %+v %v", got, err)
		}
	})
	// R3-1: прежнего рантайма нет — признак для ядра и вкладки.
	t.Run("no runtime flag", func(t *testing.T) {
		root := newRoot(t)
		writeFile(t, root, filepath.Join(fircConfDir, "awgm-ext.json"), "{}")
		writeFile(t, root, filepath.Join(fircConfDir, "groups.yaml"), legacyGroupsYAML)
		if got := detect(t, root); !got.NoRuntime {
			t.Fatalf("Info = %+v, want NoRuntime", got)
		}
		root = newRoot(t)
		writeInfo(t, root, "awgm-route.list", "/opt/sbin/fircd\n")
		writeFile(t, root, filepath.Join(fircConfDir, "awgm-ext.json"), "{}")
		writeFile(t, root, filepath.Join(fircConfDir, "groups.yaml"), legacyGroupsYAML)
		if got := detect(t, root); got.State != StateLegacy || got.NoRuntime {
			t.Fatalf("Info = %+v, want legacy with runtime", got)
		}
	})
	// N4-1: бинарь fircd или S99firc вне opkg — рантайм есть: legacy без
	// NoRuntime (запуск через скрипт, обычная парковка на старте). Появление
	// S99firc видно и через кэш.
	t.Run("runtime files outside opkg", func(t *testing.T) {
		for _, p := range []string{sbinFircd, binFircd, initScript} {
			root := newRoot(t)
			writeFile(t, root, filepath.Join(fircConfDir, "awgm-ext.json"), "{}")
			writeFile(t, root, filepath.Join(fircConfDir, "groups.yaml"), legacyGroupsYAML)
			old := time.Now().Add(-time.Hour)
			for _, q := range []string{opkgInfoDir, filepath.Join(fircConfDir, "awgm-ext.json"), filepath.Join(fircConfDir, "groups.yaml"), fircConfDir} {
				if err := os.Chtimes(filepath.Join(root, q), old, old); err != nil {
					t.Fatal(err)
				}
			}
			d := NewDetector(root)
			if got, err := d.Detect(); err != nil || !got.NoRuntime {
				t.Fatalf("%s: до: %+v %v", p, got, err)
			}
			writeFile(t, root, p, "")
			if got, err := d.Detect(); err != nil || got.State != StateLegacy || got.NoRuntime {
				t.Fatalf("%s: Info = %+v %v, want legacy with runtime", p, got, err)
			}
		}
	})
	t.Run("package installed", func(t *testing.T) {
		root := newRoot(t)
		writeInfo(t, root, "firc.control", "Package: firc\nVersion: "+MinVersion+"\n")
		writeFile(t, root, filepath.Join(fircConfDir, "awgm-ext.json"), "{}")
		writeFile(t, root, filepath.Join(fircConfDir, "groups.yaml"), legacyGroupsYAML)
		if got := detect(t, root); got.State != StateReady {
			t.Fatalf("State = %q, want ready", got.State)
		}
	})
	// R3-6: нечитаемый tunnels.yaml — не признак legacy и не сбой детектора
	// для всей панели; ошибка — только у «Установить».
	t.Run("unreadable tunnels.yaml", func(t *testing.T) {
		root := newRoot(t)
		writeFile(t, root, filepath.Join(fircConfDir, "tunnels.yaml"), "tunnels: [\n")
		if got := detect(t, root); got.State != StateAbsent {
			t.Fatalf("State = %q, want absent", got.State)
		}
	})
	// Кэш детектора сбрасывается появлением файла.
	t.Run("cache", func(t *testing.T) {
		root := newRoot(t)
		old := time.Now().Add(-time.Hour)
		if err := os.Chtimes(filepath.Join(root, opkgInfoDir), old, old); err != nil {
			t.Fatal(err)
		}
		groups := filepath.Join(fircConfDir, "groups.yaml")
		writeFile(t, root, groups, legacyGroupsYAML)
		for _, q := range []string{groups, fircConfDir} {
			if err := os.Chtimes(filepath.Join(root, q), old, old); err != nil {
				t.Fatal(err)
			}
		}
		d := NewDetector(root)
		if info, err := d.Detect(); err != nil || info.State != StateAbsent {
			t.Fatalf("Detect = %+v, %v", info, err)
		}
		ext := filepath.Join(fircConfDir, "awgm-ext.json")
		writeFile(t, root, ext, "{}")
		if err := os.Chtimes(filepath.Join(root, ext), old, old); err != nil {
			t.Fatal(err)
		}
		if info, err := d.Detect(); err != nil || info.State != StateLegacy {
			t.Fatalf("Detect = %+v, %v; want legacy", info, err)
		}
	})
}

func TestSupported(t *testing.T) {
	t.Parallel()
	cases := []struct {
		version, min string
		want         bool
	}{
		{"0.9.0", "0.9.0", true},
		{"0.9.0-2", "0.9.0", true},
		{"0.10.0", "0.9.9", true},
		{"0.8.6~git", "0.8.6", false},
		{"0.8.6~git", "0.8.5", true},
		{"0.8.5", "0.9.0", false},
		{"", "0", false},
		{"", "0.9.0", false},
	}
	for _, c := range cases {
		if got := Supported(c.version, c.min); got != c.want {
			t.Errorf("Supported(%q, %q) = %v, want %v", c.version, c.min, got, c.want)
		}
	}
}

// Минимальная версия — 0.10.0: вендорная копия UI (firc-ui) — с этого выпуска.
// Демон 0.9.x отвергает её PUT /tunnels целиком («unknown key»: select,
// interrupt, checkUrls…), а PUT /groups принимает и молча сбрасывает «скачивать
// через группу» у всех списков (viaGroup → fetchVia); сборки main до него (~git)
// младше выпуска и не проходят.
func TestMinVersion_Pinned(t *testing.T) {
	if MinVersion != "0.10.0" {
		t.Fatalf("MinVersion = %q, want 0.10.0", MinVersion)
	}
	for v, want := range map[string]bool{
		"0.9.1-1":                             false,
		"0.9.2-1":                             false,
		"0.10.0~git20261220140241.4eefeb08-1": false,
		"0.10.0-1":                            true,
		"0.10.1-1":                            true,
	} {
		if got := Supported(v, MinVersion); got != want {
			t.Errorf("Supported(%q) = %v, want %v", v, got, want)
		}
	}
}
