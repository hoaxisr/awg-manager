package router

import (
	"encoding/json"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

const (
	ruleLabelsVersion = 1
	ruleLabelsSubdir  = "rule-labels"
	maxRuleLabelRunes = 128
)

// ruleLabelsDoc is the on-disk sidecar storing optional user-defined display
// labels for route and DNS rules indexed by their 0-based position in the
// restored config. It lives outside sing-box's top-level config.d/*.json scan
// so 20-router.json / 21-fakeip.json stay 100% pure valid sing-box JSON.
type ruleLabelsDoc struct {
	Version int            `json:"version"`
	Route   map[int]string `json:"route,omitempty"`
	DNS     map[int]string `json:"dns,omitempty"`
}

func (d ruleLabelsDoc) isEmpty() bool {
	return len(d.Route) == 0 && len(d.DNS) == 0
}

func normalizeRuleLabel(s string) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return ""
	}
	var b strings.Builder
	b.Grow(len(s))
	for _, r := range s {
		if r == '\r' || r == '\n' || r == '\t' {
			b.WriteByte(' ')
			continue
		}
		if unicode.IsControl(r) {
			continue
		}
		b.WriteRune(r)
	}
	return strings.TrimSpace(b.String())
}

func validateRuleLabel(s string) error {
	if utf8.RuneCountInString(s) > maxRuleLabelRunes {
		return fmt.Errorf("rule label exceeds maximum length of %d characters", maxRuleLabelRunes)
	}
	return nil
}

func ruleLabelsEqual(a, b ruleLabelsDoc) bool {
	return maps.Equal(a.Route, b.Route) && maps.Equal(a.DNS, b.DNS)
}

func extractRuleLabels(cfg *RouterConfig) ruleLabelsDoc {
	doc := ruleLabelsDoc{Version: ruleLabelsVersion}
	if cfg == nil {
		return doc
	}
	for i, r := range cfg.Route.Rules {
		if isSystemRule(r) {
			continue
		}
		if label := normalizeRuleLabel(r.Label); label != "" {
			if doc.Route == nil {
				doc.Route = make(map[int]string)
			}
			doc.Route[i] = label
		}
	}
	for i, r := range cfg.DNS.Rules {
		if isManagedDNSChainRule(r) {
			continue
		}
		if label := normalizeRuleLabel(r.Label); label != "" {
			if doc.DNS == nil {
				doc.DNS = make(map[int]string)
			}
			doc.DNS[i] = label
		}
	}
	return doc
}

func attachRuleLabels(cfg *RouterConfig, doc ruleLabelsDoc) {
	if cfg == nil {
		return
	}
	for i := range cfg.Route.Rules {
		if isSystemRule(cfg.Route.Rules[i]) {
			cfg.Route.Rules[i].Label = ""
			continue
		}
		cfg.Route.Rules[i].Label = normalizeRuleLabel(doc.Route[i])
	}
	for i := range cfg.DNS.Rules {
		if isManagedDNSChainRule(cfg.DNS.Rules[i]) {
			cfg.DNS.Rules[i].Label = ""
			continue
		}
		cfg.DNS.Rules[i].Label = normalizeRuleLabel(doc.DNS[i])
	}
}

func stripRuleLabels(cfg *RouterConfig) {
	if cfg == nil {
		return
	}
	stripRouteRuleLabels(cfg.Route.Rules)
	for i := range cfg.DNS.Rules {
		cfg.DNS.Rules[i].Label = ""
	}
}

func stripRouteRuleLabels(rules []Rule) {
	for i := range rules {
		rules[i].Label = ""
		if len(rules[i].Rules) > 0 {
			stripRouteRuleLabels(rules[i].Rules)
		}
	}
}

func appliedRuleLabelsPath(configDir string, slot orchestrator.Slot) string {
	if configDir == "" {
		return ""
	}
	return filepath.Join(configDir, ruleLabelsSubdir, string(slot)+".json")
}

func pendingRuleLabelsPath(configDir string, slot orchestrator.Slot) string {
	if configDir == "" {
		return ""
	}
	return filepath.Join(configDir, ruleLabelsSubdir, string(slot)+".pending.json")
}

func readRuleLabelsFile(path string) (ruleLabelsDoc, bool, error) {
	empty := ruleLabelsDoc{Version: ruleLabelsVersion}
	if path == "" {
		return empty, false, nil
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return empty, false, nil
		}
		return empty, false, err
	}
	var doc ruleLabelsDoc
	if err := json.Unmarshal(raw, &doc); err != nil {
		return empty, true, fmt.Errorf("parse rule labels %s: %w", path, err)
	}
	doc.Version = ruleLabelsVersion
	if len(doc.Route) > 0 {
		clean := make(map[int]string, len(doc.Route))
		for idx, val := range doc.Route {
			if idx < 0 {
				continue
			}
			if norm := normalizeRuleLabel(val); norm != "" {
				clean[idx] = norm
			}
		}
		if len(clean) > 0 {
			doc.Route = clean
		} else {
			doc.Route = nil
		}
	}
	if len(doc.DNS) > 0 {
		clean := make(map[int]string, len(doc.DNS))
		for idx, val := range doc.DNS {
			if idx < 0 {
				continue
			}
			if norm := normalizeRuleLabel(val); norm != "" {
				clean[idx] = norm
			}
		}
		if len(clean) > 0 {
			doc.DNS = clean
		} else {
			doc.DNS = nil
		}
	}
	return doc, true, nil
}

func writeRuleLabelsFile(path string, doc ruleLabelsDoc) error {
	if path == "" {
		return nil
	}
	doc.Version = ruleLabelsVersion
	data, err := json.MarshalIndent(doc, "", "  ")
	if err != nil {
		return fmt.Errorf("marshal rule labels: %w", err)
	}
	data = append(data, '\n')
	return storage.AtomicWrite(path, data)
}

func removeRuleLabelsFile(path string) error {
	if path == "" {
		return nil
	}
	if err := os.Remove(path); err != nil && !os.IsNotExist(err) {
		return err
	}
	return nil
}

func (s *ServiceImpl) loadAppliedRuleLabels(slot orchestrator.Slot) ruleLabelsDoc {
	path := appliedRuleLabelsPath(s.configDir(), slot)
	doc, _, err := readRuleLabelsFile(path)
	if err != nil && s.appLog != nil {
		s.appLog.Warn("rule-labels", string(slot), "load applied rule labels: "+err.Error())
	}
	return doc
}

func (s *ServiceImpl) loadEffectiveRuleLabels(slot orchestrator.Slot) ruleLabelsDoc {
	dir := s.configDir()
	if slot == orchestrator.SlotRouter && s.deps.Orch != nil && s.deps.Orch.HasDraft(slot) {
		doc, exists, err := readRuleLabelsFile(pendingRuleLabelsPath(dir, slot))
		if err != nil && s.appLog != nil {
			s.appLog.Warn("rule-labels", string(slot), "load pending rule labels: "+err.Error())
		}
		if exists {
			return doc
		}
	}
	return s.loadAppliedRuleLabels(slot)
}

func (s *ServiceImpl) saveAppliedRuleLabels(slot orchestrator.Slot, doc ruleLabelsDoc) error {
	path := appliedRuleLabelsPath(s.configDir(), slot)
	if path == "" {
		return nil
	}
	if doc.isEmpty() {
		return removeRuleLabelsFile(path)
	}
	return writeRuleLabelsFile(path, doc)
}

func (s *ServiceImpl) savePendingRuleLabels(slot orchestrator.Slot, doc ruleLabelsDoc) error {
	path := pendingRuleLabelsPath(s.configDir(), slot)
	if path == "" {
		return nil
	}
	// Always write the pending file (even when empty) so that a draft clearing
	// all labels overrides the applied sidecar until Apply/Discard.
	return writeRuleLabelsFile(path, doc)
}

func (s *ServiceImpl) commitPendingRuleLabels(slot orchestrator.Slot) error {
	dir := s.configDir()
	pendingPath := pendingRuleLabelsPath(dir, slot)
	if pendingPath == "" {
		return nil
	}
	doc, exists, err := readRuleLabelsFile(pendingPath)
	if err != nil {
		return err
	}
	if !exists {
		return nil
	}
	if err := s.saveAppliedRuleLabels(slot, doc); err != nil {
		return err
	}
	return removeRuleLabelsFile(pendingPath)
}

func (s *ServiceImpl) discardPendingRuleLabels(slot orchestrator.Slot) error {
	return removeRuleLabelsFile(pendingRuleLabelsPath(s.configDir(), slot))
}

// isMDNSDropDraftMap reports a raw JSON route rule matching mdnsDropRule().
func isMDNSDropDraftMap(m map[string]any) bool {
	if m["action"] != "reject" || len(m) != 2 {
		return false
	}
	cidrs, ok := m["ip_cidr"].([]any)
	if !ok || len(cidrs) != 2 {
		return false
	}
	return cidrs[0] == "224.0.0.0/4" && cidrs[1] == "ff00::/8"
}

// remapPendingRouteLabelsForSniff adjusts pending route rule label indices when
// syncDraftSniffRule prepends or removes system sniff rule(s) in raw draft JSON.
func (s *ServiceImpl) remapPendingRouteLabelsForSniff(beforeRaw []any, added bool) error {
	dir := s.configDir()
	if dir == "" {
		return nil
	}
	doc := s.loadEffectiveRuleLabels(orchestrator.SlotRouter)
	if len(doc.Route) == 0 {
		return nil
	}
	next := make(map[int]string, len(doc.Route))
	if added {
		for idx, label := range doc.Route {
			next[idx+1] = label
		}
	} else {
		oldIdx := 0
		newIdx := 0
		for _, v := range beforeRaw {
			m, ok := v.(map[string]any)
			if ok && isMDNSDropDraftMap(m) {
				continue
			}
			if ok && isSystemSniffDraftMap(m) {
				oldIdx++
				continue
			}
			if label, exists := doc.Route[oldIdx]; exists {
				next[newIdx] = label
			}
			oldIdx++
			newIdx++
		}
	}
	if len(next) == 0 {
		doc.Route = nil
	} else {
		doc.Route = next
	}
	return s.savePendingRuleLabels(orchestrator.SlotRouter, doc)
}
