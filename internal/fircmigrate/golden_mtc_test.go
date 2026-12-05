package fircmigrate

import (
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

// TestGolden_WantSurvivesMtcLoader сверяет эталон want/ с настоящим загрузчиком mt-c:
// firc-configtool читает файлы тем же кодом, что демон, и пересохраняет их. Всё, что
// эталон обещает перенести, обязано пережить чтение и запись.
func TestGolden_WantSurvivesMtcLoader(t *testing.T) {
	tool := os.Getenv("FIRC_CONFIGTOOL")
	if tool == "" {
		t.Skip("FIRC_CONFIGTOOL не задан: собрать из ветки main mt-c " +
			"`make -C <mt-c>/src/backend-c build/host/firc-configtool` и указать путь " +
			"<mt-c>/src/backend-c/build/host/firc-configtool")
	}

	t.Run("ConfAndGroups", func(t *testing.T) {
		// Демон читает firc.conf, затем groups.yaml поверх в ту же конфигурацию;
		// resave берёт один файл, поэтому корни склеиваются.
		merged := mergeRoots(t, readNode(t, "testdata/want/firc.conf"), readNode(t, "testdata/want/groups.yaml"))
		in := filepath.Join(t.TempDir(), "firc.conf")
		writeNode(t, in, merged)
		out := runTool(t, tool, "resave", in, "0.7.0")
		if strings.Contains(out, "ERROR") {
			t.Fatalf("resave отказал:\n%s", out)
		}
		var want, got confDoc
		decodeFile(t, "testdata/want/firc.conf", &want)
		decodeFile(t, "testdata/want/groups.yaml", &want)
		if err := yaml.Unmarshal([]byte(out), &got); err != nil {
			t.Fatalf("вывод resave не YAML: %v\n%s", err, out)
		}
		if !slices.Equal(got.App.Link, want.App.Link) {
			t.Errorf("app.link = %v, want %v", got.App.Link, want.App.Link)
		}
		if got.App.HTTPWeb.Enabled != want.App.HTTPWeb.Enabled {
			t.Errorf("app.httpWeb.enabled = %v, want %v", got.App.HTTPWeb.Enabled, want.App.HTTPWeb.Enabled)
		}
		if g, w := groupNames(got.Groups), groupNames(want.Groups); !slices.Equal(g, w) {
			t.Fatalf("группы = %v, want %v", g, w)
		}
		for i, wg := range want.Groups {
			gg := got.Groups[i]
			if g, w := listShape(gg.Lists), listShape(wg.Lists); !slices.Equal(g, w) {
				t.Errorf("группа %q: lists = %v, want %v", wg.Name, g, w)
			}
		}
	})

	t.Run("Tunnels", func(t *testing.T) {
		out := filepath.Join(t.TempDir(), "tunnels.yaml")
		if msg := runTool(t, tool, "tunnels-resave", "testdata/want/tunnels.yaml", out); msg != "" {
			t.Fatalf("tunnels-resave отказал: %s", msg)
		}
		var want, got tunnelsDoc
		decodeFile(t, "testdata/want/tunnels.yaml", &want)
		decodeFile(t, out, &got)
		if g, w := tunnelShape(got.Tunnels), tunnelShape(want.Tunnels); !slices.Equal(g, w) {
			t.Errorf("туннели после загрузчика:\n got %v\nwant %v", g, w)
		}
	})

	// Обратная проверка: без конвертации загрузчик обязан отказать, иначе эталон
	// не ловит строгость tunnels.yaml и зелёный прогон ничего не доказывает.
	t.Run("LegacyTunnelsRefused", func(t *testing.T) {
		out := filepath.Join(t.TempDir(), "tunnels.yaml")
		msg := runTool(t, tool, "tunnels-resave", "testdata/legacy/tunnels.yaml", out)
		if !strings.HasPrefix(msg, "ERROR") {
			t.Fatalf("tunnels-resave принял legacy/tunnels.yaml (вывод %q)", msg)
		}
		t.Logf("отказ загрузчика: %s", msg)
	})
}

type confDoc struct {
	App struct {
		HTTPWeb struct {
			Enabled bool `yaml:"enabled"`
		} `yaml:"httpWeb"`
		Link []string `yaml:"link"`
	} `yaml:"app"`
	Groups []docGroup `yaml:"groups"`
}

type docGroup struct {
	Name  string    `yaml:"name"`
	Lists []docList `yaml:"lists"`
}

type docList struct {
	URL        string           `yaml:"url"`
	Interval   any              `yaml:"interval"`
	LastUpdate any              `yaml:"last_update"`
	Overrides  []map[string]any `yaml:"overrides"`
}

type tunnelsDoc struct {
	Tunnels []docTunnel `yaml:"tunnels"`
}

type docTunnel struct {
	ID             string `yaml:"id"`
	Device         string `yaml:"device"`
	RouterPolicies bool   `yaml:"routerPolicies"`
	Sources        []struct {
		Link         string `yaml:"link"`
		Subscription struct {
			URL string `yaml:"url"`
		} `yaml:"subscription"`
	} `yaml:"sources"`
}

func groupNames(gs []docGroup) []string {
	var out []string
	for _, g := range gs {
		out = append(out, g.Name)
	}
	return out
}

// listShape — поля списка и его правок по значению, без порядка ключей, который
// загрузчик вправе переложить. Ключ, которого загрузчик не прочёл (lastUpdate вместо
// last_update), в выводе станет нулём, а в эталоне останется пустым — расхождение.
func listShape(ls []docList) []string {
	var out []string
	for _, l := range ls {
		out = append(out, "url "+l.URL+" interval="+fmtAny(l.Interval)+" last_update="+fmtAny(l.LastUpdate))
		for _, o := range l.Overrides {
			out = append(out, "override "+fmtAny(o["rule"])+" list_type="+fmtAny(o["list_type"])+
				" type="+fmtAny(o["type"])+" enable="+fmtAny(o["enable"]))
		}
	}
	return out
}

func tunnelShape(ts []docTunnel) []string {
	var out []string
	for _, tn := range ts {
		out = append(out, "tunnel "+tn.ID+" "+tn.Device+" routerPolicies="+fmtAny(tn.RouterPolicies))
		for _, s := range tn.Sources {
			out = append(out, "  source "+s.Link+s.Subscription.URL)
		}
	}
	return out
}

func fmtAny(v any) string {
	if v == nil {
		return "-"
	}
	b, _ := yaml.Marshal(v)
	return strings.TrimSpace(string(b))
}

// runTool возвращает stdout: resave пишет туда конфигурацию или ERROR,
// tunnels-resave — пусто при успехе и строку ERROR при отказе.
func runTool(t *testing.T, tool string, args ...string) string {
	t.Helper()
	cmd := exec.Command(tool, args...)
	var stderr strings.Builder
	cmd.Stderr = &stderr
	out, err := cmd.Output()
	if _, ok := err.(*exec.ExitError); err != nil && !ok {
		t.Fatalf("%s %v: %v", tool, args, err)
	}
	if stderr.Len() > 0 {
		t.Logf("stderr %v:\n%s", args[0], stderr.String())
	}
	return strings.TrimSpace(string(out))
}

func readNode(t *testing.T, path string) *yaml.Node {
	t.Helper()
	var n yaml.Node
	decodeFile(t, path, &n)
	return &n
}

func decodeFile(t *testing.T, path string, v any) {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := yaml.Unmarshal(b, v); err != nil {
		t.Fatalf("%s: %v", path, err)
	}
}

// mergeRoots дописывает к корню conf ключи groups, которых в нём нет.
func mergeRoots(t *testing.T, conf, groups *yaml.Node) *yaml.Node {
	t.Helper()
	dst, src := conf.Content[0], groups.Content[0]
	have := map[string]bool{}
	for i := 0; i < len(dst.Content); i += 2 {
		have[dst.Content[i].Value] = true
	}
	for i := 0; i < len(src.Content); i += 2 {
		if !have[src.Content[i].Value] {
			dst.Content = append(dst.Content, src.Content[i], src.Content[i+1])
		}
	}
	return conf
}

func writeNode(t *testing.T, path string, n *yaml.Node) {
	t.Helper()
	b, err := yaml.Marshal(n)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, b, 0o600); err != nil {
		t.Fatal(err)
	}
}
