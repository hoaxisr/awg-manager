package router

import (
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Названия правил лежат рядом с конфигом, а не в нём: незнакомое поле sing-box
// отвергает. Ключ — отпечаток самого правила, а не его номер: перестановка,
// правка 20-router.json руками и возврат его из копии могут оставить правило
// без названия, но не отдать ему чужое.

const maxRuleLabelRunes = 128

// ruleLabels — ключ правила (eachRuleLabel) → название.
type ruleLabels map[string]string

func cleanRuleLabel(label string) string { return strings.Join(strings.Fields(label), " ") }

func validateRuleLabel(label string) error {
	if utf8.RuneCountInString(label) > maxRuleLabelRunes {
		return fmt.Errorf("название правила длиннее %d символов", maxRuleLabelRunes)
	}
	return nil
}

// withCleanLabel — r с приведённым названием; у системного правила его нет.
func withCleanLabel(r Rule) Rule {
	label := r.Label
	r.Label = ""
	if !isSystemRule(r) {
		r.Label = cleanRuleLabel(label)
	}
	return r
}

func withoutRuleLabels(rules []Rule) []Rule {
	out := cloneRules(rules)
	for i := range out {
		out[i].Label = ""
		out[i].Rules = withoutRuleLabels(out[i].Rules)
	}
	return out
}

// MarshalJSON — запись для sing-box: названий в ней нет, кто бы её ни делал.
func (c RouterConfig) MarshalJSON() ([]byte, error) {
	type plain RouterConfig
	c.Route.Rules = withoutRuleLabels(c.Route.Rules)
	c.DNS.Rules = slices.Clone(c.DNS.Rules)
	for i := range c.DNS.Rules {
		c.DNS.Rules[i].Label = ""
	}
	return json.Marshal(plain(c))
}

// eachRuleLabel обходит правила cfg в форме слота на диске: ключ и место
// названия. Одинаковые правила различает «какое по счёту из скольких»: стало
// их другое число — чьё название было чьим, уже не узнать, и его нет ни у
// одного.
func eachRuleLabel(cfg *RouterConfig, visit func(key string, label *string)) {
	type entry struct {
		print string
		label *string
	}
	var entries []entry
	total, seen := map[string]int{}, map[string]int{}
	add := func(kind string, rule any, label *string) {
		// Ошибки быть не может: то же правило уже прочитано из JSON либо
		// записывается в него вместе с конфигом.
		raw, _ := json.Marshal(rule)
		print := fmt.Sprintf("%s %x", kind, sha256.Sum256(raw))
		entries = append(entries, entry{print, label})
		total[print]++
	}
	bare := withoutRuleLabels(cfg.Route.Rules)
	for i := range bare {
		add("route", bare[i], &cfg.Route.Rules[i].Label)
	}
	for i, r := range cfg.DNS.Rules {
		r.Label = ""
		add("dns", r, &cfg.DNS.Rules[i].Label)
	}
	for _, e := range entries {
		seen[e.print]++
		visit(fmt.Sprintf("%s %d/%d", e.print, seen[e.print], total[e.print]), e.label)
	}
}

func (s *ServiceImpl) ruleLabelsPath(slot orchestrator.Slot) string {
	return filepath.Join(s.configDir(), "rule-labels", string(slot)+".json")
}

func readRuleLabels(path string) (ruleLabels, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("названия правил не прочитаны: %w", err)
	}
	var labels ruleLabels
	if err := json.Unmarshal(raw, &labels); err != nil {
		return nil, fmt.Errorf("файл названий правил %s повреждён, исправьте или удалите его: %w", path, err)
	}
	return labels, nil
}

// attachRuleLabels ставит правилам cfg, только что прочитанным из слота, их
// названия. Нечитаемый файл названий маршрутизации не мешает: правила остаются
// без них, причина — в журнале.
func (s *ServiceImpl) attachRuleLabels(slot orchestrator.Slot, cfg *RouterConfig) {
	labels, err := readRuleLabels(s.ruleLabelsPath(slot))
	if err != nil {
		s.appLog.Warn("rule-labels", string(slot), err.Error())
	}
	eachRuleLabel(cfg, func(key string, label *string) { *label = labels[key] })
}

// saveRuleLabels записывает названия правил cfg — в форме, в которой он ляжет
// в слот. Зовётся ДО записи слота: отказ здесь честно отменяет всю правку, а
// обрыв между записями безвреден — названия правил, которые ещё на диске
// (применённых и черновика), остаются в файле до следующей записи.
func (s *ServiceImpl) saveRuleLabels(slot orchestrator.Slot, cfg *RouterConfig) error {
	if s.deps.Orch == nil {
		return nil
	}
	path := s.ruleLabelsPath(slot)
	named := false
	eachRuleLabel(cfg, func(_ string, label *string) { named = named || *label != "" })
	saved, err := readRuleLabels(path)
	if !named && len(saved) == 0 {
		// Повреждённый файл не затираем, но и правку без названий он не держит.
		return nil
	}
	if err != nil {
		return err
	}
	next := ruleLabels{}
	for _, load := range []func(orchestrator.Slot) ([]byte, error){s.deps.Orch.LoadApplied, s.deps.Orch.LoadEffective} {
		data, err := load(slot)
		if err != nil {
			return err
		}
		onDisk, err := parseRouterConfigBytes(data)
		if err != nil {
			next = maps.Clone(saved) // чьи названия ещё нужны, не узнать — держим все
			break
		}
		eachRuleLabel(onDisk, func(key string, _ *string) {
			if label := saved[key]; label != "" {
				next[key] = label
			}
		})
	}
	eachRuleLabel(cfg, func(key string, label *string) {
		if *label == "" {
			delete(next, key)
		} else {
			next[key] = *label
		}
	})
	if maps.Equal(saved, next) {
		return nil
	}
	data, err := json.MarshalIndent(next, "", "  ")
	if err != nil {
		return err
	}
	if err := storage.AtomicWrite(path, append(data, '\n')); err != nil {
		return fmt.Errorf("названия правил не записаны: %w", err)
	}
	return nil
}
