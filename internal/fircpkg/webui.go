package fircpkg

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"reflect"
	"strings"

	"gopkg.in/yaml.v3"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Умолчания mt-c (firc_app_config_init_defaults) для отсутствующих ключей.
const (
	defaultWebUIEnabled = true
	defaultWebUIPort    = 666
)

type webUIConf struct {
	App struct {
		HTTPWeb *struct {
			Enabled *bool `yaml:"enabled"`
			Host    struct {
				Port *int `yaml:"port"`
			} `yaml:"host"`
		} `yaml:"httpWeb"`
	} `yaml:"app"`
}

func parseWebUI(raw []byte) (enabled bool, port int, err error) {
	var c webUIConf
	if err := yaml.Unmarshal(raw, &c); err != nil {
		return false, 0, err
	}
	enabled, port = defaultWebUIEnabled, defaultWebUIPort
	if h := c.App.HTTPWeb; h != nil {
		if h.Enabled != nil {
			enabled = *h.Enabled
		}
		if h.Host.Port != nil {
			port = *h.Host.Port
		}
	}
	return enabled, port, nil
}

// WebUIEnabled — включён ли веб-интерфейс firc и его порт. Нет файла — ошибка
// с os.ErrNotExist.
func WebUIEnabled(confPath string) (enabled bool, port int, err error) {
	raw, err := os.ReadFile(confPath)
	if err != nil {
		return false, 0, err
	}
	enabled, port, err = parseWebUI(raw)
	if err != nil {
		return false, 0, fmt.Errorf("%s: %w", confPath, err)
	}
	return enabled, port, nil
}

// SetWebUIEnabled правит в firc.conf одну строку app.httpWeb.enabled, не
// пере-маршаливая файл: комментарии и порядок ключей остаются. Нет ключа —
// добавляет его в свой блок. Результат сверяется с исходником разбором YAML:
// отличаться может только этот ключ, иначе ошибка и файл не тронут. Демон
// переписывает firc.conf сам, поэтому зовётся при остановленном демоне.
func SetWebUIEnabled(confPath string, on bool) error {
	raw, err := os.ReadFile(confPath)
	if err != nil {
		return err
	}
	fi, err := os.Stat(confPath)
	if err != nil {
		return err
	}
	if _, _, err := parseWebUI(raw); err != nil {
		return fmt.Errorf("%s: %w", confPath, err)
	}
	out := setEnabledLine(raw, on)
	if err := sameExceptEnabled(raw, out, on); err != nil {
		return fmt.Errorf("%s: правка app.httpWeb.enabled: %w", confPath, err)
	}
	if bytes.Equal(out, raw) {
		return nil
	}
	return storage.AtomicWritePerm(confPath, out, fi.Mode().Perm())
}

// sameExceptEnabled — after равен before с app.httpWeb.enabled = on.
func sameExceptEnabled(before, after []byte, on bool) error {
	var want, got map[string]any
	if err := yaml.Unmarshal(before, &want); err != nil {
		return err
	}
	if err := yaml.Unmarshal(after, &got); err != nil {
		return err
	}
	node := want
	for _, k := range []string{"app", "httpWeb"} {
		if node == nil {
			return errors.New("неожиданная форма файла")
		}
		child, _ := node[k].(map[string]any)
		if child == nil {
			if node[k] != nil {
				return errors.New("неожиданная форма файла")
			}
			child = map[string]any{}
			node[k] = child
		}
		node = child
	}
	node["enabled"] = on
	if !reflect.DeepEqual(want, got) {
		return errors.New("правка строкой изменила бы не только этот ключ")
	}
	return nil
}

// setEnabledLine — текстовая правка блочного YAML. Формы, которых она не
// понимает (flow-стиль и т. п.), ловит sameExceptEnabled.
func setEnabledLine(raw []byte, on bool) []byte {
	val := "false"
	if on {
		val = "true"
	}
	lines := strings.SplitAfter(string(raw), "\n")
	if len(lines) > 0 && lines[len(lines)-1] == "" {
		lines = lines[:len(lines)-1]
	}
	insert := func(at int, add ...string) {
		if at > 0 && !strings.HasSuffix(lines[at-1], "\n") {
			lines[at-1] += "\n"
		}
		lines = append(lines[:at], append(add, lines[at:]...)...)
	}
	pad := strings.Repeat

	app := findKey(lines, 0, len(lines), 0, "app")
	if app < 0 {
		insert(len(lines), "app:\n", "  httpWeb:\n", "    enabled: "+val+"\n")
		return []byte(strings.Join(lines, ""))
	}
	appEnd, step := blockOf(lines, app, 0)
	if step < 0 {
		step = 2
	}
	hw := findKey(lines, app+1, appEnd, step, "httpWeb")
	if hw < 0 {
		insert(app+1, pad(" ", step)+"httpWeb:\n", pad(" ", 2*step)+"enabled: "+val+"\n")
		return []byte(strings.Join(lines, ""))
	}
	hwEnd, child := blockOf(lines, hw, step)
	if child < 0 {
		child = 2 * step
	}
	en := findKey(lines, hw+1, hwEnd, child, "enabled")
	if en < 0 {
		insert(hw+1, pad(" ", child)+"enabled: "+val+"\n")
		return []byte(strings.Join(lines, ""))
	}
	head := pad(" ", child) + "enabled:"
	rest := lines[en][len(head):]
	trimmed := strings.TrimLeft(rest, " \t")
	gap := rest[:len(rest)-len(trimmed)]
	if gap == "" {
		gap = " "
	}
	end := strings.IndexAny(trimmed, " \t#\r\n")
	if end < 0 {
		end = len(trimmed)
	}
	lines[en] = head + gap + val + trimmed[end:]
	return []byte(strings.Join(lines, ""))
}

func skippable(line string) bool {
	s := strings.TrimSpace(line)
	return s == "" || strings.HasPrefix(s, "#")
}

func indentOf(line string) int { return len(line) - len(strings.TrimLeft(line, " ")) }

// findKey — строка «key:» с отступом indent в [from, to), иначе -1.
func findKey(lines []string, from, to, indent int, key string) int {
	for i := from; i < to; i++ {
		if skippable(lines[i]) || indentOf(lines[i]) != indent {
			continue
		}
		rest, ok := strings.CutPrefix(lines[i][indent:], key+":")
		if ok && (rest == "" || strings.ContainsAny(rest[:1], " \t\r\n")) {
			return i
		}
	}
	return -1
}

// blockOf — конец блока ключа в строке i с отступом indent и отступ его
// детей (-1, если детей нет).
func blockOf(lines []string, i, indent int) (end, child int) {
	child = -1
	for j := i + 1; j < len(lines); j++ {
		if skippable(lines[j]) {
			continue
		}
		in := indentOf(lines[j])
		if in <= indent {
			return j, child
		}
		if child < 0 {
			child = in
		}
	}
	return len(lines), child
}

// SetWebUI включает или выключает веб-интерфейс firc: останавливает работающий
// демон, правит строку и запускает его снова — даже при сбое правки, чтобы
// маршрутизация не осталась лежать. Выключение ставит отметку «веб-интерфейс
// выключила панель» (при удалении панели интерфейс включается обратно, п. 8
// спеки), включение её снимает.
func (m *Manager) SetWebUI(ctx context.Context, on bool) error {
	unlock, ok := m.e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()
	if _, err := m.need(StateReady); err != nil {
		return err
	}
	running := m.d.Running(ctx)
	if running {
		if err := m.d.Stop(ctx); err != nil {
			return err
		}
	}
	// Выключение отмечается первым (см. webUIOff), включение снимает отметку
	// после правки.
	var err error
	if !on {
		err = m.markWebUIOff(true)
	}
	if err == nil {
		err = SetWebUIEnabled(m.conf, on)
	}
	if err == nil && on {
		err = m.markWebUIOff(false)
	}
	if running {
		err = errors.Join(err, m.d.Start(ctx))
	}
	return err
}
