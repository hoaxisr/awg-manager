package fircmigrate

import (
	"bytes"
	"encoding/json"
	"os"
	"reflect"
	"regexp"
	"slices"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

func goldenServers(id string) ([]string, bool) {
	switch id {
	case "managed:Wireguard5":
		return []string{"nwg5"}, true
	case "awg_server":
		return []string{"nwg2"}, true
	}
	return nil, false
}

func readLegacyDir(t *testing.T, dir string) Legacy {
	t.Helper()
	opt := func(name string) []byte {
		b, err := os.ReadFile(dir + "/" + name)
		if os.IsNotExist(err) {
			return nil
		}
		if err != nil {
			t.Fatal(err)
		}
		return b
	}
	return Legacy{
		Groups:      opt("groups.yaml"),
		Tunnels:     opt("tunnels.yaml"),
		Conf:        opt("firc.conf"),
		Ext:         opt("awgm-ext.json"),
		ServerIface: goldenServers,
	}
}

// normYAML пропускает документ через yaml.Node и один кодировщик: сравнение не
// зависит от отступов эмиттера, но видит ключи, их порядок, значения и стиль.
func normYAML(t *testing.T, name string, b []byte) string {
	t.Helper()
	var n yaml.Node
	if err := yaml.Unmarshal(b, &n); err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	var buf bytes.Buffer
	enc := yaml.NewEncoder(&buf)
	enc.SetIndent(2)
	if err := enc.Encode(&n); err != nil {
		t.Fatal(err)
	}
	return buf.String()
}

func mustConvert(t *testing.T, in Legacy) (Converted, Report) {
	t.Helper()
	c, r, err := Convert(in)
	if err != nil {
		t.Fatalf("Convert: %v", err)
	}
	return c, r
}

func TestConvert_Golden(t *testing.T) {
	c, r := mustConvert(t, readLegacyDir(t, "testdata/legacy"))
	for _, f := range []struct {
		name string
		got  []byte
	}{{"groups.yaml", c.Groups}, {"tunnels.yaml", c.Tunnels}, {"firc.conf", c.Conf}} {
		want, err := os.ReadFile("testdata/want/" + f.name)
		if err != nil {
			t.Fatal(err)
		}
		if g, w := normYAML(t, f.name, f.got), normYAML(t, f.name, want); g != w {
			t.Errorf("%s:\n--- got\n%s\n--- want\n%s", f.name, g, w)
		}
	}
	raw, err := os.ReadFile("testdata/want/report.json")
	if err != nil {
		t.Fatal(err)
	}
	var want Report
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&want); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(r, want) {
		g, _ := json.MarshalIndent(r, "", "  ")
		t.Errorf("отчёт:\n%s", g)
	}
	if c.GroupCount != 7 || c.TunnelCount != 5 {
		t.Errorf("GroupCount=%d TunnelCount=%d, want 7 и 5", c.GroupCount, c.TunnelCount)
	}
}

func TestConvert_Idempotent(t *testing.T) {
	in := readLegacyDir(t, "testdata/want")
	c, r := mustConvert(t, in)
	if !reflect.DeepEqual(r, Report{}) {
		t.Errorf("отчёт не пуст: %+v", r)
	}
	for name, pair := range map[string][2][]byte{
		"groups.yaml": {c.Groups, in.Groups}, "tunnels.yaml": {c.Tunnels, in.Tunnels}, "firc.conf": {c.Conf, in.Conf},
	} {
		if g, w := normYAML(t, name, pair[0]), normYAML(t, name, pair[1]); g != w {
			t.Errorf("%s изменился:\n%s\n--- было\n%s", name, g, w)
		}
	}
}

const tunnelOnlyDropped = `tunnels:
- id: "keep"
  device: "tunvless1"
  sources:
  - link: "vless://u@a.example.invalid:443#A"
- id: "gone"
  device: "tunvless3"
  sources:
  - link: "trojan://p@b.example.invalid:443#B"
`

func TestConvert_TunnelWithoutSupportedSourcesIsDropped(t *testing.T) {
	groups := `groups:
- id: "a0000001"
  name: "Цепь"
  interface:
  - "tunvless1"
  - "tunvless3"
- id: "a0000002"
  name: "Прямо"
  interface: "tunvless3"
`
	c, r := mustConvert(t, Legacy{Groups: []byte(groups), Tunnels: []byte(tunnelOnlyDropped)})
	if strings.Contains(string(c.Tunnels), "tunvless3") || !strings.Contains(string(c.Tunnels), "tunvless1") {
		t.Errorf("tunnels.yaml:\n%s", c.Tunnels)
	}
	if c.TunnelCount != 1 || c.GroupCount != 2 {
		t.Errorf("TunnelCount=%d GroupCount=%d", c.TunnelCount, c.GroupCount)
	}
	if normYAML(t, "groups", c.Groups) != normYAML(t, "groups", []byte(groups)) {
		t.Errorf("группы изменились:\n%s", c.Groups)
	}
	if want := []Dropped{{"tunvless3", "no supported sources"}}; !reflect.DeepEqual(r.DroppedTunnels, want) {
		t.Errorf("DroppedTunnels = %v", r.DroppedTunnels)
	}
	if want := []Dropped{{"tunvless3", "trojan"}}; !reflect.DeepEqual(r.DroppedSources, want) {
		t.Errorf("DroppedSources = %v", r.DroppedSources)
	}
	want := []Dropped{{"Цепь", "tunvless3"}, {"Прямо", "tunvless3"}}
	if !reflect.DeepEqual(r.GroupsUsingDroppedTunnels, want) {
		t.Errorf("GroupsUsingDroppedTunnels = %v", r.GroupsUsingDroppedTunnels)
	}
}

func TestConvert_DisabledSourceIsDroppedNotEnabled(t *testing.T) {
	in := `tunnels:
- id: "t"
  device: "tunvless1"
  description: "Т"
  sources:
  - kind: "link"
    enabled: false
    link: "vless://u@off.example.invalid:443#OFF"
  - kind: "link"
    enabled: true
    link: "vless://u@on.example.invalid:443#ON"
`
	c, r := mustConvert(t, Legacy{Tunnels: []byte(in)})
	out := string(c.Tunnels)
	if strings.Contains(out, "off.example") || strings.Contains(out, "enabled") || strings.Contains(out, "kind") {
		t.Errorf("tunnels.yaml:\n%s", out)
	}
	if !strings.Contains(out, "on.example") {
		t.Errorf("включённый источник потерян:\n%s", out)
	}
	if want := []Dropped{{"Т", "disabled"}}; !reflect.DeepEqual(r.DroppedSources, want) {
		t.Errorf("DroppedSources = %v", r.DroppedSources)
	}
}

func TestConvert_KeepsUnknownGroupKeysAndOrder(t *testing.T) {
	in := `configVersion: 0.7.0
zeta: 1
groups:
- name: "Г"
  zz: "x"
  id: "a0000001"
  interface: "nwg0"
  aa: [1, 2]
  check:
    mode: "url"
  enable: true
alpha: true
`
	want := `configVersion: 0.7.0
zeta: 1
groups:
- name: "Г"
  zz: "x"
  id: "a0000001"
  interface: "nwg0"
  aa: [1, 2]
  enable: true
alpha: true
`
	c, r := mustConvert(t, Legacy{Groups: []byte(in)})
	if g, w := normYAML(t, "got", c.Groups), normYAML(t, "want", []byte(want)); g != w {
		t.Errorf("got:\n%s\nwant:\n%s", g, w)
	}
	if !slices.Equal(r.LostGroupChecks, []string{"Г"}) {
		t.Errorf("LostGroupChecks = %v", r.LostGroupChecks)
	}
}

func TestConvert_KeepsRouterPolicies(t *testing.T) {
	in := `tunnels:
- id: "t"
  device: "opkgtun0"
  routerPolicies: true
  sources:
  - link: "tt://u:p@a.example.invalid:443#A"
`
	c, _ := mustConvert(t, Legacy{Tunnels: []byte(in)})
	var doc tunnelsDoc
	if err := yaml.Unmarshal(c.Tunnels, &doc); err != nil {
		t.Fatal(err)
	}
	if len(doc.Tunnels) != 1 || !doc.Tunnels[0].RouterPolicies {
		t.Errorf("routerPolicies потерян:\n%s", c.Tunnels)
	}
}

func TestConvert_LinkDeduplicated(t *testing.T) {
	conf := "app:\n  link:\n  - br0\n"
	ext := `{"serverRouting":{"enabledServers":["a","b","a"],"awgServer":true}}`
	ifaces := map[string][]string{"a": {"br0", "nwg1"}, "b": {"nwg1", "nwg2", "nwg2"}, "awg_server": {"nwg2"}}
	c, r := mustConvert(t, Legacy{Conf: []byte(conf), Ext: []byte(ext), ServerIface: func(id string) ([]string, bool) {
		v, ok := ifaces[id]
		return v, ok
	}})
	var doc confDoc
	if err := yaml.Unmarshal(c.Conf, &doc); err != nil {
		t.Fatal(err)
	}
	if want := []string{"br0", "nwg1", "nwg2"}; !slices.Equal(doc.App.Link, want) {
		t.Errorf("app.link = %v, want %v", doc.App.Link, want)
	}
	if want := []string{"nwg1", "nwg2"}; !slices.Equal(r.LinkAdded, want) {
		t.Errorf("LinkAdded = %v, want %v", r.LinkAdded, want)
	}
}

func TestConvert_WebUIOff(t *testing.T) {
	for name, conf := range map[string]string{
		"включён":   "app:\n  httpWeb:\n    enabled: true\n    host:\n      port: 666\n  link:\n  - br0\n",
		"без ключа": "app:\n  link:\n  - br0\n",
		"без файла": "",
		"без app":   "configVersion: 0.7.0\n",
	} {
		t.Run(name, func(t *testing.T) {
			in := Legacy{}
			if conf != "" {
				in.Conf = []byte(conf)
			}
			c, _ := mustConvert(t, in)
			var doc confDoc
			if err := yaml.Unmarshal(c.Conf, &doc); err != nil {
				t.Fatal(err)
			}
			var raw struct {
				App struct {
					HTTPWeb struct {
						Enabled *bool `yaml:"enabled"`
					} `yaml:"httpWeb"`
				} `yaml:"app"`
			}
			_ = yaml.Unmarshal(c.Conf, &raw)
			if raw.App.HTTPWeb.Enabled == nil || *raw.App.HTTPWeb.Enabled {
				t.Errorf("app.httpWeb.enabled не false:\n%s", c.Conf)
			}
			// Отсутствующий app.link у mt-c значит [br0]: явный список обязан его сохранить.
			if !slices.Equal(doc.App.Link, []string{"br0"}) {
				t.Errorf("app.link = %v", doc.App.Link)
			}
		})
	}
}

func TestConvert_MissingExtAndTunnels(t *testing.T) {
	groups := "groups:\n- id: \"a0000001\"\n  name: \"Г\"\n  interface: \"nwg0\"\n"
	c, r, err := Convert(Legacy{Groups: []byte(groups), Conf: []byte("app:\n  link:\n  - br0\n")})
	if err != nil {
		t.Fatal(err)
	}
	if c.Tunnels != nil || c.TunnelCount != 0 || c.GroupCount != 1 {
		t.Errorf("Tunnels=%q TunnelCount=%d GroupCount=%d", c.Tunnels, c.TunnelCount, c.GroupCount)
	}
	if !reflect.DeepEqual(r, Report{}) {
		t.Errorf("отчёт не пуст: %+v", r)
	}
	c, _, err = Convert(Legacy{})
	if err != nil {
		t.Fatal(err)
	}
	if c.Groups != nil || c.Tunnels != nil {
		t.Errorf("пустой вход дал файлы: groups=%q tunnels=%q", c.Groups, c.Tunnels)
	}
}

func TestConvert_MalformedYamlIsErrorNamingFile(t *testing.T) {
	bad := []byte("a: [\n")
	for name, in := range map[string]Legacy{
		"groups.yaml":   {Groups: bad},
		"tunnels.yaml":  {Tunnels: bad},
		"firc.conf":     {Conf: bad},
		"awgm-ext.json": {Ext: []byte("{")},
	} {
		_, _, err := Convert(in)
		if err == nil || !strings.Contains(err.Error(), name) {
			t.Errorf("%s: err = %v", name, err)
		}
	}
}

func TestConvert_SchemeCaseAndWhitespace(t *testing.T) {
	in := `tunnels:
- id: "t"
  device: "tunvless1"
  sources:
  - link: "  VLESS://u@a.example.invalid:443#A "
  - link: "Hy2://p@b.example.invalid:443#B"
  - link: " Trojan://p@c.example.invalid:443#C"
`
	c, r := mustConvert(t, Legacy{Tunnels: []byte(in)})
	var doc tunnelsDoc
	if err := yaml.Unmarshal(c.Tunnels, &doc); err != nil {
		t.Fatal(err)
	}
	var links []string
	for _, s := range doc.Tunnels[0].Sources {
		links = append(links, s.Link)
	}
	want := []string{"vless://u@a.example.invalid:443#A", "hy2://p@b.example.invalid:443#B"}
	if !slices.Equal(links, want) {
		t.Errorf("ссылки = %q, want %q", links, want)
	}
	if want := []Dropped{{"tunvless1", "trojan"}}; !reflect.DeepEqual(r.DroppedSources, want) {
		t.Errorf("DroppedSources = %v", r.DroppedSources)
	}
}

func TestConvert_NoSecretsInReport(t *testing.T) {
	in := readLegacyDir(t, "testdata/legacy")
	in.Tunnels = append(in.Tunnels, []byte(`- id: "x"
  device: "tunvless9"
  sources:
  - link: "secretuser:secretpass@nohost.example.invalid"
  - link: "  WeIrD+proto://topsecret@x.example.invalid#S "
  - link: "leakuser:leakpass@y.example.invalid://z"
`)...)
	_, r := mustConvert(t, in)
	out, err := json.Marshal(r)
	if err != nil {
		t.Fatal(err)
	}
	var doc struct {
		Tunnels []struct {
			Sources []struct {
				Link string `yaml:"link"`
			} `yaml:"sources"`
		} `yaml:"tunnels"`
	}
	if err := yaml.Unmarshal(in.Tunnels, &doc); err != nil {
		t.Fatal(err)
	}
	split := regexp.MustCompile(`[@:/?#&=+]+`)
	scheme := regexp.MustCompile(`^[A-Za-z][A-Za-z0-9+.-]*://`)
	checked := 0
	for _, tn := range doc.Tunnels {
		for _, s := range tn.Sources {
			rest := scheme.ReplaceAllString(strings.TrimSpace(s.Link), "")
			for _, part := range append(split.Split(rest, -1), rest) {
				if len(part) < 4 {
					continue
				}
				checked++
				if strings.Contains(string(out), part) {
					t.Errorf("в отчёте часть ссылки %q", part)
				}
			}
		}
	}
	if checked < 20 {
		t.Fatalf("проверено частей: %d", checked)
	}
}

func TestConvert_VlessRouterModeReported(t *testing.T) {
	for _, mode := range []bool{false, true} {
		_, r := mustConvert(t, Legacy{VlessRouterMode: mode})
		if r.VlessServerToDirect != mode {
			t.Errorf("VlessRouterMode=%v → VlessServerToDirect=%v", mode, r.VlessServerToDirect)
		}
	}
}

func TestConvert_FilterKeptOnlyIfPortable(t *testing.T) {
	cases := map[string]bool{
		`^(NL|DE)-`: true,
		`nl`:        true,
		`a{2}`:      true,
		`a{2,}`:     true,
		`a{2,5}`:    true,
		`[{*]x`:     true,
		`\{x`:       true,
		`(?i)nl`:    false,
		`^*`:        false,
		`*a`:        false,
		`(+a)`:      false,
		`a|?b`:      false,
		`a{1`:       false,
		`a{x}`:      false,
		`a{,2}`:     false,
		`\d+`:       false,
	}
	for filter, keep := range cases {
		in := "tunnels:\n- id: \"t\"\n  device: \"tunvless1\"\n  filter: " + yamlQuote(filter) +
			"\n  sources:\n  - link: \"vless://u@a.example.invalid:443#A\"\n"
		c, r := mustConvert(t, Legacy{Tunnels: []byte(in)})
		kept := strings.Contains(string(c.Tunnels), "filter:")
		if kept != keep {
			t.Errorf("filter %q: оставлен=%v, want %v", filter, kept, keep)
		}
		if lost := slices.Equal(r.LostFilters, []string{"tunvless1"}); lost == keep {
			t.Errorf("filter %q: LostFilters = %v", filter, r.LostFilters)
		}
	}
}

func yamlQuote(s string) string {
	b, _ := json.Marshal(s)
	return string(b)
}
