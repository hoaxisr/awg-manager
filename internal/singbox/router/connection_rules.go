package router

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"golang.org/x/net/publicsuffix"
	"net/netip"
	"slices"
	"sort"
	"strings"
)

type FlowEdit struct {
	FlowID    string `json:"flowId"`
	Confirmed bool   `json:"confirmed"`
	Mode      string `json:"mode"`
	Revision  string `json:"revision"`
	Kind      string `json:"kind"`
	Value     string `json:"value"`
	Index     int    `json:"index"`
	Insert    bool   `json:"insert"`
	Outbound  string `json:"outbound"`
}
type FlowRule struct {
	Index    int    `json:"index"`
	Outbound string `json:"outbound"`
	Kind     string `json:"kind"`
	Sample   string `json:"sample"`
}
type FlowOptions struct {
	Mode      string     `json:"mode"`
	Revision  string     `json:"revision"`
	Outbounds []string   `json:"outbounds"`
	Rules     []FlowRule `json:"rules"`
	First     int        `json:"first"`
	End       int        `json:"end"`
}

var ErrFlowBusy = errors.New("transition in progress")

type FlowConflict struct {
	Position int    `json:"position"`
	Outbound string `json:"outbound"`
	Shadow   bool   `json:"shadow"`
}

func (e *FlowConflict) Error() string { return "overlapping rule" }
func (e *FlowConflict) Unwrap() error { return ErrFlowDuplicate }

var ErrFlowChanged = errors.New("routing configuration changed")
var ErrFlowDuplicate = errors.New("target already present")

// Only read non-secret fields of applied slots. Never classify by tag spelling.
func (s *ServiceImpl) FlowTypes(mode string) map[string]string {
	result := map[string]string{}
	if s.deps.Orch == nil {
		return result
	}
	slots := []orchestrator.Slot{orchestrator.SlotBase, orchestrator.SlotTunnels, orchestrator.SlotSubscriptions, orchestrator.SlotAwg, orchestrator.SlotUser}
	if mode == "fakeip-tun" {
		slots = append(slots, orchestrator.SlotFakeIP)
	} else {
		slots = append(slots, orchestrator.SlotRouter)
	}
	enabled := map[orchestrator.Slot]bool{}
	for _, state := range s.deps.Orch.Snapshot() {
		enabled[state.Slot] = state.Enabled
	}
	for _, slot := range slots {
		if !enabled[slot] {
			continue
		}
		raw, err := s.deps.Orch.LoadApplied(slot)
		if err != nil {
			continue
		}
		var v struct {
			Outbounds []struct {
				Tag, Type, Detour string
				Bind              string `json:"bind_interface"`
			} `json:"outbounds"`
		}
		if json.Unmarshal(raw, &v) != nil {
			continue
		}
		for _, o := range v.Outbounds {
			if o.Tag == "" {
				continue
			}
			typ := o.Type
			if o.Detour != "" {
				typ = "detour"
			} else if typ == "direct" && o.Bind != "" {
				typ = "bound"
			}
			if slot == orchestrator.SlotAwg && typ == "bound" {
				typ = "vpn"
			}
			if old, ok := result[o.Tag]; ok && old != typ {
				typ = "unknown"
			}
			result[o.Tag] = typ
		}
	}
	return result
}

func (s *ServiceImpl) flowMode(ctx context.Context) (string, error) {
	if s.deps.Orch == nil {
		return "", ErrFlowChanged
	}
	st, err := s.deps.Settings.Load()
	if err != nil || st == nil {
		return "", ErrFlowChanged
	}
	cfg := st.SingboxRouter
	if !cfg.Enabled || cfg.RoutingEngine == "firc" {
		return "", ErrFlowChanged
	}
	status, err := s.GetStatus(ctx)
	if err != nil || !status.Enabled || !status.Active || status.RoutingEngine == "firc" {
		return "", ErrFlowChanged
	}
	if s.deps.Singbox == nil {
		return "", ErrFlowChanged
	}
	if running, _ := s.deps.Singbox.IsRunning(); !running {
		return "", ErrFlowChanged
	}
	switch cfg.RoutingMode {
	case "fakeip-tun", "policy-tun", "tproxy":
		return cfg.RoutingMode, nil
	case "":
		return "tproxy", nil
	}
	return "", ErrFlowChanged
}

// A quick append must not widen a logical, managed or restricted matcher.
func flowField(r *Rule) (string, *[]string) {
	if isSystemRule(*r) || r.AwgmManaged != "" || r.Type != "" || r.Mode != "" || !r.ActionIsRoute() || r.Outbound == "" ||
		len(r.Rules)+len(r.SourceIPCIDR)+len(r.SourceMACAddress)+len(r.Port)+len(r.RuleSet)+len(r.Inbound)+len(r.AuthUser) > 0 ||
		r.Protocol != "" || r.Network != "" || r.IPIsPrivate != nil {
		return "", nil
	}
	switch {
	case len(r.Domain) > 0 && len(r.DomainSuffix)+len(r.IPCIDR) == 0:
		return "domain", &r.Domain
	case len(r.DomainSuffix) > 0 && len(r.Domain)+len(r.IPCIDR) == 0:
		return "suffix", &r.DomainSuffix
	case len(r.IPCIDR) > 0 && len(r.Domain)+len(r.DomainSuffix) == 0:
		return "cidr", &r.IPCIDR
	}
	return "", nil
}
func (s *ServiceImpl) flowOptions(ctx context.Context, mode string, c *RouterConfig) FlowOptions {
	tags := map[string]bool{"direct": true}
	for _, o := range c.Outbounds {
		if o.Type != "block" && o.Type != "dns" {
			tags[o.Tag] = true
		}
	}
	if x := s.deps.SubscriptionComposites; x != nil {
		for _, o := range x.ListSubscriptionComposites() {
			tags[o.Tag] = true
		}
	}
	if x := s.deps.AWGTags; x != nil {
		v, _ := x.ListTags(ctx)
		for _, o := range v {
			tags[o.Tag] = true
		}
	}
	if x := s.deps.SingboxTunnels; x != nil {
		v, _ := x.ListTunnelTags(ctx)
		for _, o := range v {
			tags[o] = true
		}
	}
	opts := FlowOptions{Mode: mode, Rules: []FlowRule{}, End: len(c.Route.Rules)}
	for tag := range tags {
		if tag != "" && tag != "block" && tag != "dns" {
			opts.Outbounds = append(opts.Outbounds, tag)
		}
	}
	sort.Strings(opts.Outbounds)
	for i, r := range c.Route.Rules {
		if isAutolistOwnerRule(r) {
			opts.End = min(opts.End, i)
			continue
		}
		if isSystemRule(r) || r.AwgmManaged != "" {
			opts.First = i + 1
			continue
		}
		if kind, field := flowField(&r); field != nil && tags[r.Outbound] {
			opts.Rules = append(opts.Rules, FlowRule{i, r.Outbound, kind, (*field)[0]})
		}
	}
	raw, _ := json.Marshal([]any{mode, c.Route, c.Outbounds, opts.Outbounds})
	opts.Revision = fmt.Sprintf("%x", sha256.Sum256(raw))
	return opts
}

func (s *ServiceImpl) ConnectionOptions(ctx context.Context) (FlowOptions, error) {
	if !s.transitionMu.TryLock() {
		return FlowOptions{}, ErrFlowBusy
	}
	defer s.transitionMu.Unlock()
	mode, err := s.flowMode(ctx)
	if err != nil {
		return FlowOptions{}, err
	}
	c, err := s.loadRouterConfigForMode(mode)
	if err != nil {
		return FlowOptions{}, err
	}
	return s.flowOptions(ctx, mode, s.ruleSetMaterializer().restoreConfig(c)), nil
}

func ValidFlowTarget(k, v string) bool { return validFlowTarget(k, v) }
func validFlowTarget(kind, value string) bool {
	if kind == "cidr" {
		p, err := netip.ParsePrefix(value)
		return err == nil && p.Bits() > 0 && p.Masked() == p && !p.Addr().Is4In6() && p.Addr().IsGlobalUnicast() && !p.Overlaps(netip.MustParsePrefix("198.18.0.0/15"))
	}
	if kind != "domain" && kind != "suffix" || len(value) > 253 || !strings.Contains(value, ".") {
		return false
	}
	if kind == "suffix" {
		if _, e := publicsuffix.EffectiveTLDPlusOne(value); e != nil {
			return false
		}
	}
	if _, err := netip.ParseAddr(value); err == nil {
		return false
	}
	for _, part := range strings.Split(value, ".") {
		if len(part) < 1 || len(part) > 63 || part[0] == '-' || part[len(part)-1] == '-' {
			return false
		}
		for _, ch := range part {
			if !(ch >= 'a' && ch <= 'z' || ch >= '0' && ch <= '9' || ch == '-') {
				return false
			}
		}
	}
	return true
}
func applyFlow(c *RouterConfig, o FlowOptions, e FlowEdit) error {
	if e.Revision != o.Revision || e.Mode != o.Mode || e.Revision == "" {
		return ErrFlowChanged
	}
	if !validFlowTarget(e.Kind, e.Value) {
		return ErrInvalidMatchers
	}
	for i, r := range c.Route.Rules {
		kind, values := flowField(&r)
		if values == nil {
			continue
		}
		for _, raw := range *values {
			value := strings.TrimSuffix(strings.ToLower(raw), ".")
			if kind == e.Kind && value == e.Value {
				return &FlowConflict{i + 1, r.Outbound, false}
			}
			if i >= e.Index {
				continue
			}
			covers := kind == "suffix" && (e.Kind == "domain" || e.Kind == "suffix") && (e.Value == value || strings.HasSuffix(e.Value, "."+value))
			if kind == "cidr" && e.Kind == "cidr" {
				a, err := netip.ParsePrefix(value)
				b, _ := netip.ParsePrefix(e.Value)
				covers = err == nil && a.Bits() <= b.Bits() && a.Contains(b.Addr())
			}
			if covers {
				return &FlowConflict{i + 1, r.Outbound, true}
			}
		}
	}
	if e.Insert {
		if e.Index < o.First || e.Index > o.End || !slices.Contains(o.Outbounds, e.Outbound) {
			return ErrRuleProtected
		}
		r := Rule{Action: "route", Outbound: e.Outbound}
		switch e.Kind {
		case "domain":
			r.Domain = []string{e.Value}
		case "suffix":
			r.DomainSuffix = []string{e.Value}
		case "cidr":
			r.IPCIDR = []string{e.Value}
		}
		if err := c.AddRule(r); err != nil {
			return err
		}
		n := len(c.Route.Rules) - 1
		copy(c.Route.Rules[e.Index+1:], c.Route.Rules[e.Index:n])
		c.Route.Rules[e.Index] = r
		return nil
	}
	if err := userRuleAt(c, e.Index, nil); err != nil {
		return err
	}
	r := c.Route.Rules[e.Index]
	kind, v := flowField(&r)
	if v == nil || kind != e.Kind || !slices.Contains(o.Outbounds, r.Outbound) {
		return ErrRuleProtected
	}
	*v = append(slices.Clone(*v), e.Value)
	return c.UpdateRule(e.Index, r)
}

func (s *ServiceImpl) SaveConnectionRule(ctx context.Context, e FlowEdit) error {
	if !s.transitionMu.TryLock() {
		return ErrFlowBusy
	}
	defer s.transitionMu.Unlock()
	mode, err := s.flowMode(ctx)
	if err != nil || mode != e.Mode {
		return ErrFlowChanged
	}
	write := s.withConfig
	if mode == "fakeip-tun" {
		if !e.Confirmed {
			return ErrFlowChanged
		}
		write = s.fakeipWithConfig
	}
	return write(ctx, "rules", func(c *RouterConfig) error {
		st, err := s.deps.Settings.Load()
		if err != nil || st == nil || !st.SingboxRouter.Enabled || st.SingboxRouter.RoutingEngine == "firc" {
			return ErrFlowChanged
		}
		for _, pool := range []string{st.SingboxRouter.FakeIPPool4, st.SingboxRouter.FakeIPPool6} {
			if p, err := netip.ParsePrefix(pool); err == nil && mode == "fakeip-tun" {
				if x, err := netip.ParsePrefix(e.Value); err == nil && x.Overlaps(p) {
					return ErrInvalidMatchers
				}
			}
		}
		return applyFlow(c, s.flowOptions(ctx, mode, c), e)
	})
}
