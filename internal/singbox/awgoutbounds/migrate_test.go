package awgoutbounds

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// legacyFile — 15-awg.json автогенератора до 2.22: по outbound'у и серверу
// dns-<tag> на каждый туннель.
const legacyFile = `{
  "outbounds": [
    {"type": "direct", "tag": "awg-a", "bind_interface": "nwg0", "domain_resolver": {"server": "dns-awg-a"}},
    {"type": "direct", "tag": "awg-b", "bind_interface": "nwg1", "domain_resolver": {"server": "dns-awg-b"}},
    {"type": "direct", "tag": "awg-sys-W0", "bind_interface": "nwg5", "domain_resolver": {"server": "dns-awg-sys-W0"}}
  ],
  "dns": {"servers": [
    {"type": "udp", "tag": "dns-awg-a", "server": "10.8.0.1", "detour": "awg-a"},
    {"type": "udp", "tag": "dns-awg-b", "server": "1.1.1.1", "detour": "awg-b"},
    {"type": "udp", "tag": "dns-awg-sys-W0", "server": "1.1.1.1", "detour": "awg-sys-W0"}
  ]}
}`

func writeFile(t *testing.T, dir, rel, body string) {
	t.Helper()
	p := filepath.Join(dir, rel)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

type migrateEnv struct {
	configDir, marker string
}

func newMigrateEnv(t *testing.T) migrateEnv {
	t.Helper()
	e := migrateEnv{configDir: t.TempDir(), marker: filepath.Join(t.TempDir(), "awg-outbounds.migrated")}
	writeFile(t, e.configDir, "15-awg.json", legacyFile)
	return e
}

// tagsAfter — теги outbound'ов и серверов 15-awg.json после миграции.
func (e migrateEnv) tagsAfter(t *testing.T) (outbounds, servers []string) {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join(e.configDir, "15-awg.json"))
	if err != nil {
		t.Fatal(err)
	}
	f, err := parseFile(raw)
	if err != nil {
		t.Fatal(err)
	}
	for _, o := range f.Outbounds {
		outbounds = append(outbounds, o.Tag)
	}
	for _, s := range f.DNS.Servers {
		servers = append(servers, s.Tag)
	}
	return outbounds, servers
}

func (e migrateEnv) run(t *testing.T, extra ...string) (bool, []string) {
	t.Helper()
	var logs []string
	changed, err := MigrateUnreferenced(e.configDir, e.marker, extra, func(m string) { logs = append(logs, m) })
	if err != nil {
		t.Fatalf("migrate: %v", err)
	}
	return changed, logs
}

func eq(a []string, b ...string) bool { return strings.Join(a, ",") == strings.Join(b, ",") }

func TestMigrate_ReferenceSources(t *testing.T) {
	cases := []struct {
		name  string
		rel   string
		body  string
		extra []string
	}{
		{"правило 20", "20-router.json", `{"route":{"rules":[{"domain_suffix":["x.com"],"outbound":"awg-a"}]}}`, nil},
		{"вложенное правило pending/20", "pending/20-router.json", `{"route":{"rules":[{"type":"logical","rules":[{"outbound":"awg-a"}]}]}}`, nil},
		{"disabled/21 член группы", "disabled/21-fakeip.json", `{"outbounds":[{"type":"selector","tag":"g","outbounds":["awg-a","direct"]}]}`, nil},
		{"route.final 21", "21-fakeip.json", `{"route":{"final":"awg-a"}}`, nil},
		{"90-user", "90-user.json", `{"route":{"rules":[{"outbound":"awg-a"}]}}`, nil},
		{"QoS-слот 18", "18-qos-routes.json", `{"route":{"rules":[{"inbound":["qos-1"],"outbound":"awg-a"}]}}`, nil},
		{"detour DNS-сервера 20", "20-router.json", `{"dns":{"servers":[{"tag":"x","type":"udp","server":"9.9.9.9","detour":"awg-a"}]}}`, nil},
		{"download_detour", "20-router.json", `{"route":{"rule_set":[{"tag":"rs","download_detour":"awg-a"}]}}`, nil},
		{"настройки и прокси (extra)", "", "", []string{"awg-a"}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			e := newMigrateEnv(t)
			if tc.rel != "" {
				writeFile(t, e.configDir, tc.rel, tc.body)
			}
			changed, logs := e.run(t, tc.extra...)
			obs, srvs := e.tagsAfter(t)
			if !changed || !eq(obs, "awg-a") || !eq(srvs, "dns-awg-a") {
				t.Fatalf("changed=%v outbounds=%v servers=%v", changed, obs, srvs)
			}
			if len(logs) != 1 || !strings.Contains(logs[0], "awg-b") || !strings.Contains(logs[0], "awg-sys-W0") {
				t.Fatalf("журнал: %v", logs)
			}
		})
	}
}

// Селектор прокси для устройств перечисляет ВСЕ AWG-теги — это не ссылка:
// ссылка прокси — выбранный выход (extra), иначе ничего бы не удалилось.
func TestMigrate_DeviceProxySlotIsNotAReference(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "12-deviceproxy.json", `{"outbounds":[{"type":"selector","tag":"dp","outbounds":["awg-a","awg-b","awg-sys-W0"],"default":"awg-a"}]}`)
	e.run(t, "awg-b")
	if obs, _ := e.tagsAfter(t); !eq(obs, "awg-b") {
		t.Fatalf("outbounds=%v", obs)
	}
}

// Значение-домен, совпавшее с тегом, ссылкой не считается.
func TestMigrate_DomainValueIsNotAReference(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "20-router.json", `{"route":{"rules":[{"domain":["awg-a"],"outbound":"direct"}]}}`)
	e.run(t)
	if obs, srvs := e.tagsAfter(t); len(obs) != 0 || len(srvs) != 0 {
		t.Fatalf("outbounds=%v servers=%v", obs, srvs)
	}
}

func TestMigrate_NoReferencesRemovesAllWithDNS(t *testing.T) {
	e := newMigrateEnv(t)
	changed, _ := e.run(t)
	obs, srvs := e.tagsAfter(t)
	if !changed || len(obs) != 0 || len(srvs) != 0 {
		t.Fatalf("changed=%v outbounds=%v servers=%v", changed, obs, srvs)
	}
}

// На dns-awg-b ссылается правило DNS — сервер остаётся, а с ним и outbound
// (его detour), иначе конфиг не соберётся.
func TestMigrate_ReferencedDNSServerKeepsOutbound(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "20-router.json", `{"dns":{"rules":[{"domain_suffix":["corp"],"server":"dns-awg-b"}]}}`)
	e.run(t)
	if obs, srvs := e.tagsAfter(t); !eq(obs, "awg-b") || !eq(srvs, "dns-awg-b") {
		t.Fatalf("outbounds=%v servers=%v", obs, srvs)
	}
}

func stat(t *testing.T, p string) time.Time {
	t.Helper()
	st, err := os.Stat(p)
	if err != nil {
		t.Fatal(err)
	}
	return st.ModTime()
}

func backdate(t *testing.T, p string) time.Time {
	t.Helper()
	old := time.Now().Add(-time.Hour).Truncate(time.Second)
	if err := os.Chtimes(p, old, old); err != nil {
		t.Fatal(err)
	}
	return old
}

// Всё нужно — файл не переписывается; маркер ставится.
func TestMigrate_NothingToChangeDoesNotWrite(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "20-router.json", `{"route":{"rules":[{"outbound":"awg-a"},{"outbound":"awg-b"},{"outbound":"awg-sys-W0"}]}}`)
	p := filepath.Join(e.configDir, "15-awg.json")
	old := backdate(t, p)
	changed, logs := e.run(t)
	if changed || len(logs) != 0 || !stat(t, p).Equal(old) {
		t.Fatalf("changed=%v logs=%v mtime=%v want %v", changed, logs, stat(t, p), old)
	}
	if _, err := os.Stat(e.marker); err != nil {
		t.Fatalf("маркер: %v", err)
	}
}

// Повтор (маркер есть) не трогает файл, даже если на outbound'ы ссылок нет:
// после 2.22 их создаёт пользователь, неиспользуемый — не мусор.
func TestMigrate_RepeatDoesNotWrite(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "20-router.json", `{"route":{"rules":[{"outbound":"awg-a"}]}}`)
	e.run(t)
	// Пользователь добавил outbound без ссылок.
	writeFile(t, e.configDir, "15-awg.json", `{"outbounds":[{"type":"direct","tag":"awg-a","bind_interface":"nwg0"},{"type":"direct","tag":"mine","bind_interface":"nwg1"}],"dns":{"servers":[]}}`)
	p := filepath.Join(e.configDir, "15-awg.json")
	old := backdate(t, p)
	oldMarker := backdate(t, e.marker)
	changed, logs := e.run(t)
	if changed || len(logs) != 0 || !stat(t, p).Equal(old) || !stat(t, e.marker).Equal(oldMarker) {
		t.Fatalf("повтор записал: changed=%v logs=%v", changed, logs)
	}
	if obs, _ := e.tagsAfter(t); !eq(obs, "awg-a", "mine") {
		t.Fatalf("outbounds=%v", obs)
	}
}

func TestMigrate_NoFileSetsMarker(t *testing.T) {
	e := migrateEnv{configDir: t.TempDir(), marker: filepath.Join(t.TempDir(), "m")}
	changed, _ := e.run(t)
	if changed {
		t.Fatal("changed без файла")
	}
	if _, err := os.Stat(e.marker); err != nil {
		t.Fatalf("маркер: %v", err)
	}
	if _, err := os.Stat(filepath.Join(e.configDir, "15-awg.json")); !os.IsNotExist(err) {
		t.Fatalf("файл создан: %v", err)
	}
}

// Нечитаемый слот — отказ без записи и без маркера: повтор на следующем старте.
func TestMigrate_UnreadableSlotFailsClosed(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "20-router.json", `{"route":`)
	writeFile(t, e.configDir, "disabled/21-fakeip.json", `{broken "awg-b"`)
	_, err := MigrateUnreferenced(e.configDir, e.marker, nil, func(string) {})
	// Невалидный JSON ищется консервативно: тег в кавычках — ссылка.
	if err != nil {
		t.Fatalf("migrate: %v", err)
	}
	if obs, _ := e.tagsAfter(t); !eq(obs, "awg-b") {
		t.Fatalf("outbounds=%v", obs)
	}
	// Каталог без прав — ошибка чтения.
	e2 := newMigrateEnv(t)
	if err := os.Mkdir(filepath.Join(e2.configDir, "pending"), 0o000); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chmod(filepath.Join(e2.configDir, "pending"), 0o755) })
	if os.Geteuid() == 0 {
		t.Skip("root читает каталог без прав")
	}
	old2 := backdate(t, filepath.Join(e2.configDir, "15-awg.json"))
	if _, err := MigrateUnreferenced(e2.configDir, e2.marker, nil, func(string) {}); err == nil {
		t.Fatal("ждали ошибку чтения")
	}
	if !stat(t, filepath.Join(e2.configDir, "15-awg.json")).Equal(old2) {
		t.Fatal("файл переписан при ошибке")
	}
	if _, err := os.Stat(e2.marker); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен при ошибке")
	}
}

func TestFindReferences_Runtime(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, dir, "15-awg.json", `{"outbounds":[{"type":"direct","tag":"nl","bind_interface":"nwg0"}]}`)
	writeFile(t, dir, "12-deviceproxy.json", `{"outbounds":[{"type":"selector","tag":"dp","outbounds":["nl"]}]}`)
	writeFile(t, dir, "20-router.json", `{"route":{"rules":[{"domain_suffix":["nl"],"outbound":"direct"}]},"dns":{"rules":[{"server":"dns-nl"}]}}`)
	got, err := FindReferences(dir, []string{"nl", "dns-nl"})
	if err != nil {
		t.Fatal(err)
	}
	if got["nl"] || !got["dns-nl"] {
		t.Fatalf("got %v", got)
	}
}
