package fircmigrate

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

func writeFile(t *testing.T, path, body string, perm os.FileMode) {
	t.Helper()
	if err := os.WriteFile(path, []byte(body), perm); err != nil {
		t.Fatal(err)
	}
}

func readFile(t *testing.T, path string) string {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(b)
}

func TestReadLegacyKeenDNS(t *testing.T) {
	cases := []struct {
		name, body  string
		wantEnabled bool
		wantGroup   string
		wantIfaces  []string
	}{
		{
			name: "цепочка прокси-группы",
			body: `{"proxyGroups":[{"id":"pg1","interfaces":["nwg1","eth3"]}],
				"keenDnsCloud":{"enabled":true,"proxyGroupId":"pg1","interfaces":["tunvless0"]}}`,
			wantEnabled: true, wantGroup: "pg1", wantIfaces: []string{"nwg1", "eth3"},
		},
		{
			name:        "свои интерфейсы без dns и пустых",
			body:        `{"keenDnsCloud":{"enabled":true,"interfaces":["dns"," ","tunvless0","tunvless0"]}}`,
			wantEnabled: true, wantIfaces: []string{"tunvless0"},
		},
		{
			name: "группа не найдена — свои интерфейсы",
			body: `{"proxyGroups":[{"id":"pg2","interfaces":["nwg1"]}],
				"keenDnsCloud":{"enabled":true,"proxyGroupId":"pg1","interfaces":["tunvless0"]}}`,
			wantEnabled: true, wantGroup: "pg1", wantIfaces: []string{"tunvless0"},
		},
		{
			name:       "выключено",
			body:       `{"keenDnsCloud":{"enabled":false,"interfaces":["tunvless0"]}}`,
			wantIfaces: []string{"tunvless0"},
		},
		{
			name: "настройки нет",
			body: `{"proxyGroups":[],"serverRouting":{"enabledServers":[]}}`,
		},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			p := filepath.Join(t.TempDir(), "awgm-ext.json")
			writeFile(t, p, c.body, 0o644)
			enabled, group, ifaces, err := ReadLegacyKeenDNS(p)
			if err != nil {
				t.Fatal(err)
			}
			if enabled != c.wantEnabled || group != c.wantGroup || !slices.Equal(ifaces, c.wantIfaces) {
				t.Errorf("got (%v, %q, %q), want (%v, %q, %q)", enabled, group, ifaces, c.wantEnabled, c.wantGroup, c.wantIfaces)
			}
		})
	}
}

func TestReadLegacyKeenDNS_MissingFileIsNothing(t *testing.T) {
	enabled, group, ifaces, err := ReadLegacyKeenDNS(filepath.Join(t.TempDir(), "awgm-ext.json"))
	if err != nil || enabled || group != "" || ifaces != nil {
		t.Errorf("got (%v, %q, %q, %v)", enabled, group, ifaces, err)
	}
}

func TestReadLegacyKeenDNS_CorruptFileIsError(t *testing.T) {
	p := filepath.Join(t.TempDir(), "awgm-ext.json")
	writeFile(t, p, `{"keenDnsCloud":`, 0o644)
	if _, _, _, err := ReadLegacyKeenDNS(p); err == nil {
		t.Error("err = nil")
	}
}

func TestClearLegacyKeenDNS_RemovesOnlyItsKey(t *testing.T) {
	p := filepath.Join(t.TempDir(), "awgm-ext.json")
	writeFile(t, p, `{"globalTarget":"g1","proxyGroups":[{"id":"pg1","name":"PG","interfaces":["nwg1"]}],
		"serverRouting":{"enabledServers":["awg_server"],"awgServer":true},"groupLinks":null,"unknownKey":{"x":1},
		"keenDnsCloud":{"enabled":true,"proxyGroupId":"pg1"}}`, 0o644)
	if err := ClearLegacyKeenDNS(p); err != nil {
		t.Fatal(err)
	}
	var got map[string]json.RawMessage
	if err := json.Unmarshal([]byte(readFile(t, p)), &got); err != nil {
		t.Fatal(err)
	}
	if _, ok := got["keenDnsCloud"]; ok {
		t.Error("keenDnsCloud остался")
	}
	for _, k := range []string{"globalTarget", "proxyGroups", "serverRouting", "groupLinks", "unknownKey"} {
		if _, ok := got[k]; !ok {
			t.Errorf("ключ %s потерян", k)
		}
	}
	if string(got["groupLinks"]) != "null" {
		t.Errorf("groupLinks = %s", got["groupLinks"])
	}
	if enabled, _, _, err := ReadLegacyKeenDNS(p); err != nil || enabled {
		t.Errorf("после очистки: %v %v", enabled, err)
	}
	if st, _ := os.Stat(p); st.Mode().Perm() != 0o644 {
		t.Errorf("mode = %v", st.Mode().Perm())
	}
}

func TestClearLegacyKeenDNS_NoKeyLeavesFileUntouched(t *testing.T) {
	p := filepath.Join(t.TempDir(), "awgm-ext.json")
	body := `{"b":1,  "a":2}`
	writeFile(t, p, body, 0o644)
	if err := ClearLegacyKeenDNS(p); err != nil {
		t.Fatal(err)
	}
	if got := readFile(t, p); got != body {
		t.Errorf("файл переписан: %s", got)
	}
}

func TestClearLegacyKeenDNS_MissingFileIsNoop(t *testing.T) {
	p := filepath.Join(t.TempDir(), "awgm-ext.json")
	if err := ClearLegacyKeenDNS(p); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(p); !os.IsNotExist(err) {
		t.Errorf("файл создан: %v", err)
	}
}

// Случаи TestReleaseLegacyWANTunnels из internal/firc на файле tunnels.yaml.
const legacyTunnelsYAML = `configVersion: 0.7.0
# комментарий пользователя
tunnels:
    - id: a
      uplink:
        kind: iface
        ref: ppp0
      endpointDns:
        - 1.1.1.1
      futureKey: keep
      inbounds:
        - port: 1099
          listen: br0
          node: '*'
        - port: 41000
          listen: lo
          node: '*'
        - port: 42000
          listen: br0
          node: '*'
    - id: b
      uplink:
        kind: iface
        ref: eth3
      inbounds:
        - port: 43000
          listen: lo
          node: '*'
        - port: 1099
          listen: lo
          node: '*'
    - id: user
      uplink:
        kind: iface
        ref: eth3
`

type testInbound struct {
	Port   int    `yaml:"port"`
	Listen string `yaml:"listen"`
}

type testTunnel struct {
	ID          string            `yaml:"id"`
	Uplink      map[string]string `yaml:"uplink"`
	EndpointDNS []string          `yaml:"endpointDns"`
	FutureKey   string            `yaml:"futureKey"`
	Inbounds    []testInbound     `yaml:"inbounds"`
}

func loadTestTunnels(t *testing.T, path string) []testTunnel {
	t.Helper()
	var doc struct {
		ConfigVersion string       `yaml:"configVersion"`
		Tunnels       []testTunnel `yaml:"tunnels"`
	}
	if err := yaml.Unmarshal([]byte(readFile(t, path)), &doc); err != nil {
		t.Fatal(err)
	}
	if doc.ConfigVersion != "0.7.0" {
		t.Errorf("configVersion = %q", doc.ConfigVersion)
	}
	return doc.Tunnels
}

func ports(in []testInbound) []int {
	var out []int
	for _, i := range in {
		out = append(out, i.Port)
	}
	return out
}

func legacyWANFixture(t *testing.T, tunnels, records string) (tunnelsPath, inboundsPath string) {
	t.Helper()
	dir := t.TempDir()
	tunnelsPath = filepath.Join(dir, "tunnels.yaml")
	inboundsPath = filepath.Join(dir, ".awgm-uplink-inbounds.json")
	if tunnels != "" {
		writeFile(t, tunnelsPath, tunnels, 0o644)
	}
	if records != "" {
		writeFile(t, inboundsPath, records, 0o600)
	}
	return tunnelsPath, inboundsPath
}

func TestReleaseLegacyWAN(t *testing.T) {
	tp, ip := legacyWANFixture(t, legacyTunnelsYAML, `{"a":42000}`)
	if err := ReleaseLegacyWAN(tp, ip, []string{"a", "b"}); err != nil {
		t.Fatal(err)
	}
	got := loadTestTunnels(t, tp)
	if len(got) != 3 {
		t.Fatalf("tunnels = %+v", got)
	}
	a := got[0]
	// Выход и endpointDns — настройки fircd: остаются; незнакомые ключи тоже.
	if a.Uplink["ref"] != "ppp0" || len(a.EndpointDNS) != 1 || a.FutureKey != "keep" {
		t.Errorf("a changed: %+v", a)
	}
	// С записью опознаётся только записанный порт (в том числе перенесённый на br0).
	if !slices.Equal(ports(a.Inbounds), []int{1099, 41000}) {
		t.Errorf("a inbounds = %+v", a.Inbounds)
	}
	// Без записи входы не трогаются: вход пула на lo может быть пользовательским.
	if !slices.Equal(ports(got[1].Inbounds), []int{43000, 1099}) {
		t.Errorf("b inbounds = %+v", got[1].Inbounds)
	}
	body := readFile(t, tp)
	if !strings.Contains(body, "# комментарий пользователя") {
		t.Error("комментарий потерян")
	}
	if st, _ := os.Stat(tp); st.Mode().Perm() != 0o600 {
		t.Errorf("mode = %v", st.Mode().Perm())
	}
	if _, err := os.Stat(ip); !os.IsNotExist(err) {
		t.Errorf("файл записей не удалён: %v", err)
	}

	// Повтор: записей уже нет — файл не трогается.
	if err := ReleaseLegacyWAN(tp, ip, []string{"a", "b"}); err != nil {
		t.Fatal(err)
	}
	if readFile(t, tp) != body {
		t.Error("повтор переписал файл")
	}
}

func TestReleaseLegacyWAN_LastInboundDropsKey(t *testing.T) {
	tp, ip := legacyWANFixture(t, "tunnels:\n    - id: a\n      inbounds:\n        - port: 42000\n          listen: 127.0.0.1\n          node: '*'\n", `{"a":42000}`)
	if err := ReleaseLegacyWAN(tp, ip, []string{"a"}); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(readFile(t, tp), "inbounds") {
		t.Errorf("inbounds остался:\n%s", readFile(t, tp))
	}
}

func TestReleaseLegacyWAN_OnlyPoolWithoutCredentials(t *testing.T) {
	tp, ip := legacyWANFixture(t, `tunnels:
    - id: a
      inbounds:
        - {port: 42000, listen: lo, node: '*', user: u, password: p}
        - {port: 42000, listen: lo, node: n1}
        - {port: 42000, listen: eth0, node: '*'}
`, `{"a":42000}`)
	before := readFile(t, tp)
	if err := ReleaseLegacyWAN(tp, ip, []string{"a"}); err != nil {
		t.Fatal(err)
	}
	if readFile(t, tp) != before {
		t.Errorf("тронут чужой вход:\n%s", readFile(t, tp))
	}
}

func TestReleaseLegacyWAN_TopLevelList(t *testing.T) {
	tp, ip := legacyWANFixture(t, "- id: a\n  inbounds:\n    - port: 42000\n      listen: lo\n      node: '*'\n    - port: 1099\n      listen: br0\n      node: '*'\n", `{"a":42000}`)
	if err := ReleaseLegacyWAN(tp, ip, []string{"a"}); err != nil {
		t.Fatal(err)
	}
	var list []testTunnel
	if err := yaml.Unmarshal([]byte(readFile(t, tp)), &list); err != nil {
		t.Fatal(err)
	}
	if len(list) != 1 || !slices.Equal(ports(list[0].Inbounds), []int{1099}) {
		t.Errorf("list = %+v", list)
	}
}

func TestReleaseLegacyWAN_NoRefsOnlyRemovesRecords(t *testing.T) {
	tp, ip := legacyWANFixture(t, legacyTunnelsYAML, `{"a":42000}`)
	if err := ReleaseLegacyWAN(tp, ip, nil); err != nil {
		t.Fatal(err)
	}
	if readFile(t, tp) != legacyTunnelsYAML {
		t.Error("tunnels.yaml тронут")
	}
	if _, err := os.Stat(ip); !os.IsNotExist(err) {
		t.Errorf("файл записей не удалён: %v", err)
	}
}

func TestReleaseLegacyWAN_MissingTunnelsFile(t *testing.T) {
	tp, ip := legacyWANFixture(t, "", `{"a":42000}`)
	if err := ReleaseLegacyWAN(tp, ip, []string{"a"}); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(tp); !os.IsNotExist(err) {
		t.Errorf("tunnels.yaml создан: %v", err)
	}
	if _, err := os.Stat(ip); !os.IsNotExist(err) {
		t.Errorf("файл записей не удалён: %v", err)
	}
}

func TestReleaseLegacyWAN_CorruptTunnelsKeepsRecords(t *testing.T) {
	tp, ip := legacyWANFixture(t, "tunnels: [\n", `{"a":42000}`)
	if err := ReleaseLegacyWAN(tp, ip, []string{"a"}); err == nil {
		t.Fatal("err = nil")
	}
	if _, err := os.Stat(ip); err != nil {
		t.Errorf("файл записей удалён до успеха: %v", err)
	}
}

// I-1: признаки конфигурации прежнего рантайма без него самого.
func TestLegacyFormat(t *testing.T) {
	for _, tc := range []struct {
		name  string
		files map[string]string
		want  bool
	}{
		{"empty dir", nil, false},
		{"mt-c files", map[string]string{"tunnels.yaml": readFile(t, "testdata/want/tunnels.yaml"), "firc.conf": "app: {}\n"}, false},
		{"awgm-ext.json", map[string]string{"awgm-ext.json": "{}"}, true},
		{"configVersion in tunnels.yaml", map[string]string{"tunnels.yaml": readFile(t, "testdata/legacy/tunnels.yaml")}, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			for name, body := range tc.files {
				if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o600); err != nil {
					t.Fatal(err)
				}
			}
			got, err := LegacyFormat(dir)
			if err != nil || got != tc.want {
				t.Fatalf("LegacyFormat = %v, %v; want %v", got, err, tc.want)
			}
		})
	}
	t.Run("missing dir", func(t *testing.T) {
		if got, err := LegacyFormat(filepath.Join(t.TempDir(), "none")); err != nil || got {
			t.Fatalf("LegacyFormat = %v, %v", got, err)
		}
	})
	// N-8: нечитаемый tunnels.yaml держит установку — текст говорит, какой
	// файл и что с ним сделать (выхода из интерфейса нет).
	t.Run("unreadable tunnels.yaml says what to do", func(t *testing.T) {
		dir := t.TempDir()
		if err := os.WriteFile(filepath.Join(dir, "tunnels.yaml"), []byte("tunnels: [\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		_, err := LegacyFormat(dir)
		if err == nil {
			t.Fatal("want error")
		}
		for _, want := range []string{filepath.Join(dir, "tunnels.yaml"), "исправьте", "удалите"} {
			if !strings.Contains(err.Error(), want) {
				t.Errorf("err = %q, нет %q", err, want)
			}
		}
	})
}
