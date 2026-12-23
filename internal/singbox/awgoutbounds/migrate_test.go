package awgoutbounds

import (
	"errors"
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

// recLog — журнал миграции: info и warn раздельно.
type recLog struct{ info, warn []string }

func (l *recLog) Info(_, _, m string)  { l.info = append(l.info, m) }
func (l *recLog) Warn(_, _, m string)  { l.warn = append(l.warn, m) }
func (l *recLog) Error(_, _, m string) { l.warn = append(l.warn, m) }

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

// refsOf — поиск ссылок, который отвечает набором refs.
func refsOf(refs ...string) func([]string) (map[string]bool, error) {
	return func(tags []string) (map[string]bool, error) {
		out := map[string]bool{}
		for _, r := range refs {
			out[r] = true
		}
		return out, nil
	}
}

func (e migrateEnv) run(t *testing.T, refs ...string) (bool, *recLog) {
	t.Helper()
	log := &recLog{}
	changed, err := MigrateUnreferenced(e.configDir, e.marker, refsOf(refs...), nil, log)
	if err != nil {
		t.Fatalf("migrate: %v", err)
	}
	return changed, log
}

func eq(a []string, b ...string) bool { return strings.Join(a, ",") == strings.Join(b, ",") }

func TestMigrate_ReferencedKeptOthersRemoved(t *testing.T) {
	e := newMigrateEnv(t)
	changed, log := e.run(t, "awg-a")
	obs, srvs := e.tagsAfter(t)
	if !changed || !eq(obs, "awg-a") || !eq(srvs, "dns-awg-a") {
		t.Fatalf("changed=%v outbounds=%v servers=%v", changed, obs, srvs)
	}
	if len(log.info) != 2 || !strings.Contains(log.info[0], "awg-b") || !strings.Contains(log.info[0], "awg-sys-W0") {
		t.Fatalf("журнал: %+v", log)
	}
	// Что перенесено — видно в журнале (Review Focus 1).
	if !strings.Contains(log.info[1], "awg-a") || strings.Contains(log.info[1], "awg-b") {
		t.Fatalf("журнал переноса: %+v", log.info)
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
	e.run(t, "dns-awg-b")
	if obs, srvs := e.tagsAfter(t); !eq(obs, "awg-b") || !eq(srvs, "dns-awg-b") {
		t.Fatalf("outbounds=%v servers=%v", obs, srvs)
	}
}

// D2: несколько используемых выходов на одном интерфейсе остаются все, в
// журнал — предупреждение.
func TestMigrate_SharedInterfaceKeptWithWarning(t *testing.T) {
	e := newMigrateEnv(t)
	writeFile(t, e.configDir, "15-awg.json", `{"outbounds":[
		{"type":"direct","tag":"nl","bind_interface":"nwg0"},
		{"type":"direct","tag":"nl-dns","bind_interface":"nwg0"},
		{"type":"direct","tag":"de","bind_interface":"nwg1"},
		{"type":"direct","tag":"gone","bind_interface":"nwg1"}],"dns":{"servers":[]}}`)
	_, log := e.run(t, "nl", "nl-dns", "de")
	if obs, _ := e.tagsAfter(t); !eq(obs, "nl", "nl-dns", "de") {
		t.Fatalf("outbounds=%v", obs)
	}
	if len(log.warn) != 1 || !strings.Contains(log.warn[0], "nwg0") || !strings.Contains(log.warn[0], "nl, nl-dns") {
		t.Fatalf("warn: %v", log.warn)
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
	p := filepath.Join(e.configDir, "15-awg.json")
	old := backdate(t, p)
	changed, log := e.run(t, "awg-a", "awg-b", "awg-sys-W0")
	if changed || len(log.info) != 1 || !strings.Contains(log.info[0], "awg-sys-W0") || !stat(t, p).Equal(old) {
		t.Fatalf("changed=%v logs=%v mtime=%v want %v", changed, log.info, stat(t, p), old)
	}
	if _, err := os.Stat(e.marker); err != nil {
		t.Fatalf("маркер: %v", err)
	}
}

// Повтор (маркер есть) не трогает файл, даже если на outbound'ы ссылок нет:
// после 2.22 их создаёт пользователь, неиспользуемый — не мусор.
func TestMigrate_RepeatDoesNotWrite(t *testing.T) {
	e := newMigrateEnv(t)
	e.run(t, "awg-a")
	// Пользователь добавил outbound без ссылок.
	writeFile(t, e.configDir, "15-awg.json", `{"outbounds":[{"type":"direct","tag":"awg-a","bind_interface":"nwg0"},{"type":"direct","tag":"mine","bind_interface":"nwg1"}],"dns":{"servers":[]}}`)
	p := filepath.Join(e.configDir, "15-awg.json")
	old := backdate(t, p)
	oldMarker := backdate(t, e.marker)
	changed, log := e.run(t)
	if changed || len(log.info) != 0 || !stat(t, p).Equal(old) || !stat(t, e.marker).Equal(oldMarker) {
		t.Fatalf("повтор записал: changed=%v logs=%v", changed, log.info)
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

// Поиск ссылок не ответил — отказ без записи и без маркера: повтор на
// следующем старте.
func TestMigrate_ReferenceFailureFailsClosed(t *testing.T) {
	e := newMigrateEnv(t)
	p := filepath.Join(e.configDir, "15-awg.json")
	old := backdate(t, p)
	_, err := MigrateUnreferenced(e.configDir, e.marker, func([]string) (map[string]bool, error) {
		return nil, errors.New("read 20-router.json: is a directory")
	}, nil, &recLog{})
	if err == nil {
		t.Fatal("ждали ошибку")
	}
	if !stat(t, p).Equal(old) {
		t.Fatal("файл переписан при ошибке")
	}
	if _, err := os.Stat(e.marker); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен при ошибке")
	}
}

// R1: шаг наследия 20/21 получает теги 15-awg.json до поиска ссылок (снятая
// копия тега не удерживает выход в 15); его отказ — без записи и без маркера.
func TestMigrate_LegacyStepBeforeReferences(t *testing.T) {
	e := newMigrateEnv(t)
	p := filepath.Join(e.configDir, "15-awg.json")
	old := backdate(t, p)
	var order []string
	legacy := func(tags []string) error {
		order = append(order, "legacy:"+strings.Join(tags, ","))
		return errors.New("parse pending/20-router.json")
	}
	refs := func([]string) (map[string]bool, error) {
		order = append(order, "refs")
		return map[string]bool{}, nil
	}
	if _, err := MigrateUnreferenced(e.configDir, e.marker, refs, legacy, &recLog{}); err == nil {
		t.Fatal("ждали ошибку")
	}
	if !eq(order, "legacy:awg-a,awg-b,awg-sys-W0") {
		t.Fatalf("order = %v", order)
	}
	if !stat(t, p).Equal(old) {
		t.Fatal("файл переписан при ошибке")
	}
	if _, err := os.Stat(e.marker); !os.IsNotExist(err) {
		t.Fatal("маркер поставлен при ошибке")
	}
	order = nil
	legacy = func(tags []string) error {
		order = append(order, "legacy:"+strings.Join(tags, ","))
		return nil
	}
	if _, err := MigrateUnreferenced(e.configDir, e.marker, refs, legacy, &recLog{}); err != nil {
		t.Fatal(err)
	}
	if !eq(order, "legacy:awg-a,awg-b,awg-sys-W0", "refs") {
		t.Fatalf("order = %v", order)
	}
}

// R1: файла 15 нет — шаг наследия всё равно идёт (теги пусты).
func TestMigrate_LegacyStepWithoutFile(t *testing.T) {
	e := migrateEnv{configDir: t.TempDir(), marker: filepath.Join(t.TempDir(), "m")}
	called := false
	legacy := func(tags []string) error { called = len(tags) == 0; return nil }
	if _, err := MigrateUnreferenced(e.configDir, e.marker, refsOf(), legacy, &recLog{}); err != nil || !called {
		t.Fatalf("err=%v called=%v", err, called)
	}
}
