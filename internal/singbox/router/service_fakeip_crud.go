package router

import (
	"context"
	"fmt"
	"regexp"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// ---------------------------------------------------------------------------
// FakeIPConfigService — isolated fakeip-tun CRUD surface (SlotFakeIP)
//
// All 26 methods mirror the tproxy router CRUD (service.go / service_dns.go)
// but route exclusively through fakeipWithConfig / loadFakeIPConfig instead of
// withConfig / loadRouterConfig. The pure RouterConfig mutation methods are
// shared and unchanged.
//
// SSE event labels match the router versions so the frontend can reuse the
// same event names on both config paths.
// ---------------------------------------------------------------------------

// --- DNS servers ---

func (s *ServiceImpl) FakeIPListDNSServers(ctx context.Context) ([]DNSServer, error) {
	cfg, err := s.loadFakeIPConfig()
	if err != nil {
		return nil, err
	}
	return cfg.DNS.Servers, nil
}

func (s *ServiceImpl) FakeIPAddDNSServer(ctx context.Context, srv DNSServer) error {
	if err := s.dnsBindAddressLocal(srv); err != nil {
		return err
	}
	return s.fakeipWithConfig(ctx, "dns-servers", func(c *RouterConfig) error { return c.AddDNSServer(srv) })
}

func (s *ServiceImpl) FakeIPUpdateDNSServer(ctx context.Context, tag string, srv DNSServer) error {
	bindErr := s.dnsBindAddressLocal(srv)
	return s.fakeipWithConfig(ctx, "dns-servers", func(c *RouterConfig) error {
		if bindErr != nil && !keepsDNSBindAddress(c, tag, srv) {
			return bindErr
		}
		return c.UpdateDNSServer(tag, srv)
	})
}

func (s *ServiceImpl) FakeIPDeleteDNSServer(ctx context.Context, tag string, force bool) error {
	return s.fakeipWithConfig(ctx, "dns-servers", func(c *RouterConfig) error { return c.DeleteDNSServer(tag, force) })
}

func (s *ServiceImpl) FakeIPMoveDNSServer(ctx context.Context, from, to int, expected *DNSServer) error {
	return s.fakeipWithConfig(ctx, "dns-servers", func(c *RouterConfig) error {
		if err := checkExpectedMove(expected, c.DNS.Servers, from, to); err != nil {
			return err
		}
		return c.MoveDNSServer(from, to)
	})
}

// --- DNS rules ---

func (s *ServiceImpl) FakeIPListDNSRules(ctx context.Context) ([]DNSRule, error) {
	cfg, err := s.loadFakeIPConfig()
	if err != nil {
		return nil, err
	}
	return s.ruleSetMaterializer().restoreConfig(cfg).DNS.Rules, nil
}

func (s *ServiceImpl) FakeIPAddDNSRule(ctx context.Context, r DNSRule) error {
	return s.fakeipWithConfig(ctx, "dns-rules", func(c *RouterConfig) error { return c.AddDNSRule(r) })
}

func (s *ServiceImpl) FakeIPUpdateDNSRule(ctx context.Context, index int, r DNSRule, expected *DNSRule) error {
	return s.fakeipWithConfig(ctx, "dns-rules", func(c *RouterConfig) error {
		if err := checkExpectedDNSRule(expected, c.DNS.Rules, index); err != nil {
			return err
		}
		return c.UpdateDNSRule(index, r)
	})
}

func (s *ServiceImpl) FakeIPDeleteDNSRule(ctx context.Context, index int, expected *DNSRule) error {
	return s.fakeipWithConfig(ctx, "dns-rules", func(c *RouterConfig) error {
		if err := checkExpectedDNSRule(expected, c.DNS.Rules, index); err != nil {
			return err
		}
		return c.DeleteDNSRule(index)
	})
}

func (s *ServiceImpl) FakeIPMoveDNSRule(ctx context.Context, from, to int, expected *DNSRule) error {
	return s.fakeipWithConfig(ctx, "dns-rules", func(c *RouterConfig) error {
		if err := checkExpectedDNSRuleMove(expected, c.DNS.Rules, from, to); err != nil {
			return err
		}
		return c.MoveDNSRule(from, to)
	})
}

// --- DNS globals ---

func (s *ServiceImpl) FakeIPGetDNSGlobals(ctx context.Context) (string, string, string, error) {
	cfg, err := s.loadFakeIPConfig()
	if err != nil {
		return "", "", "", err
	}
	return cfg.DNS.Final, cfg.DNS.Strategy, cfg.DNS.Timeout, nil
}

func (s *ServiceImpl) FakeIPSetDNSGlobals(ctx context.Context, final, strategy, timeout string) error {
	if err := s.fakeipWithConfig(ctx, "dns-globals", func(c *RouterConfig) error { return c.SetDNSGlobals(final, strategy, timeout) }); err != nil {
		return err
	}
	// Примирять base здесь больше не нужно: дефолт strategy лежит в
	// 99-defaults.json и перекрывается слотом 21 сам (first-file-wins).
	return nil
}

// --- Route rules ---

func (s *ServiceImpl) FakeIPListRules(ctx context.Context) ([]Rule, error) {
	cfg, err := s.loadFakeIPConfig()
	if err != nil {
		return nil, err
	}
	return s.ruleSetMaterializer().restoreConfig(cfg).Route.Rules, nil
}

func (s *ServiceImpl) FakeIPAddRule(ctx context.Context, r Rule) error {
	return s.fakeipWithConfig(ctx, "rules", func(c *RouterConfig) error { return c.AddRule(r) })
}

func (s *ServiceImpl) FakeIPUpdateRule(ctx context.Context, index int, r Rule, expected *Rule) error {
	return s.fakeipWithConfig(ctx, "rules", func(c *RouterConfig) error {
		if err := checkExpectedAt(expected, c.Route.Rules, index); err != nil {
			return err
		}
		return c.UpdateRule(index, r)
	})
}

func (s *ServiceImpl) FakeIPDeleteRule(ctx context.Context, index int, expected *Rule) error {
	return s.fakeipWithConfig(ctx, "rules", func(c *RouterConfig) error {
		if err := checkExpectedAt(expected, c.Route.Rules, index); err != nil {
			return err
		}
		return c.DeleteRule(index)
	})
}

func (s *ServiceImpl) FakeIPMoveRule(ctx context.Context, from, to int, expected *Rule) error {
	return s.fakeipWithConfig(ctx, "rules", func(c *RouterConfig) error {
		if err := checkExpectedMove(expected, c.Route.Rules, from, to); err != nil {
			return err
		}
		return c.MoveRule(from, to)
	})
}

// FakeIPBulkSetRuleOutbound is the fakeip-tun (SlotFakeIP) counterpart of
// BulkSetRuleOutbound — same validation, routed through fakeipWithConfig.
func (s *ServiceImpl) FakeIPBulkSetRuleOutbound(ctx context.Context, indices []int, outbound string, expected []Rule) error {
	return s.fakeipWithConfig(ctx, "rules", func(c *RouterConfig) error {
		if err := checkExpectedRules(expected, c.Route.Rules, indices); err != nil {
			return err
		}
		return bulkSetRuleOutbound(c, indices, outbound, func(t string) bool { return s.isKnownOutboundTag(ctx, t, c) })
	})
}

// --- Route final ---

// FakeIPSetRouteFinal sets route.final on the fakeip config slot.
// Validates that tag is a known outbound tag (mirrors SetRouteFinal exactly).
func (s *ServiceImpl) FakeIPSetRouteFinal(ctx context.Context, tag string) error {
	return s.fakeipWithConfig(ctx, "route", func(c *RouterConfig) error {
		if !s.isKnownOutboundTag(ctx, tag, c) {
			return fmt.Errorf("unknown outbound tag %q for route.final", tag)
		}
		return c.SetRouteFinal(tag)
	})
}

// --- Rule sets ---

func (s *ServiceImpl) FakeIPListRuleSets(ctx context.Context) ([]RuleSet, error) {
	cfg, err := s.loadFakeIPConfig()
	if err != nil {
		return nil, err
	}
	restored := s.ruleSetMaterializer().restoreConfig(cfg)
	return restored.Route.RuleSet, nil
}

// FakeIPAddRuleSet adds a rule set to the fakeip config slot.
// Mirrors AddRuleSet defaulting of Type/Format/UpdateInterval.
func (s *ServiceImpl) FakeIPAddRuleSet(ctx context.Context, rs RuleSet) error {
	if rs.Type == "" {
		rs.Type = "remote"
	}
	if rs.Format == "" && rs.Type != "inline" {
		rs.Format = "binary"
	}
	if rs.UpdateInterval == "" && rs.Type == "remote" {
		rs.UpdateInterval = "24h"
	}
	return s.fakeipWithConfig(ctx, "rulesets", func(c *RouterConfig) error { return c.AddRuleSet(rs) })
}

// FakeIPUpdateRuleSet updates a rule set in the fakeip config slot.
// Mirrors UpdateRuleSet defaulting of Type/Format/UpdateInterval.
func (s *ServiceImpl) FakeIPUpdateRuleSet(ctx context.Context, tag string, rs RuleSet) error {
	if rs.Type == "" {
		rs.Type = "remote"
	}
	if rs.Format == "" && rs.Type != "inline" {
		rs.Format = "binary"
	}
	if rs.UpdateInterval == "" && rs.Type == "remote" {
		rs.UpdateInterval = "24h"
	}
	return s.fakeipWithConfig(ctx, "rulesets", func(c *RouterConfig) error { return c.UpdateRuleSet(tag, rs) })
}

// FakeIPBulkSetRuleSetDetour is the fakeip-tun (SlotFakeIP) counterpart of
// BulkSetRuleSetDetour — same validation, routed through fakeipWithConfig.
func (s *ServiceImpl) FakeIPBulkSetRuleSetDetour(ctx context.Context, tags []string, detour string) error {
	return s.fakeipWithConfig(ctx, "rulesets", func(c *RouterConfig) error {
		return bulkSetRuleSetDetour(c, tags, detour, func(t string) bool { return s.isKnownOutboundTag(ctx, t, c) })
	})
}

func (s *ServiceImpl) FakeIPDeleteRuleSet(ctx context.Context, tag string, force bool) error {
	inlineTag := tag
	if base, ok := inlineTagFromSRSTag(tag); ok {
		inlineTag = base
	}
	return s.fakeipWithConfig(ctx, "rulesets", func(c *RouterConfig) error {
		if err := c.DeleteRuleSet(inlineTag, force); err != nil {
			return err
		}
		if s.deps.Orch == nil {
			s.ruleSetMaterializer().removeInlineArtifacts(orchestrator.SlotFakeIP, inlineTag)
		}
		return nil
	})
}

// --- Composite outbounds ---

func (s *ServiceImpl) FakeIPListCompositeOutbounds(ctx context.Context) ([]CompositeOutboundView, error) {
	cfg, err := s.loadFakeIPConfig()
	if err != nil {
		return nil, err
	}
	own := cfg.CompositeOutbounds()
	out := make([]CompositeOutboundView, 0, len(own))
	for _, o := range own {
		out = append(out, CompositeOutboundView{Outbound: o, Source: "router"})
	}
	if s.deps.SubscriptionComposites != nil {
		for _, o := range s.deps.SubscriptionComposites.ListSubscriptionComposites() {
			out = append(out, CompositeOutboundView{Outbound: o, Source: "subscription"})
		}
	}
	return out, nil
}

func (s *ServiceImpl) FakeIPAddCompositeOutbound(ctx context.Context, o Outbound) error {
	if err := s.awgBindErr(ctx, o); err != nil {
		return err
	}
	if strings.EqualFold(o.Type, "direct") {
		if err := s.validateBindInterface(ctx, o.BindInterface); err != nil {
			return err
		}
	}
	return s.fakeipWithConfig(ctx, "outbounds", func(c *RouterConfig) error {
		if err := s.validateCompositeTag(ctx, "", o); err != nil {
			return err
		}
		if err := s.validateCompositeMembers(ctx, o, c, orchestrator.SlotFakeIP); err != nil {
			return err
		}
		return c.AddCompositeOutbound(o)
	})
}

func (s *ServiceImpl) FakeIPUpdateCompositeOutbound(ctx context.Context, tag string, o Outbound) error {
	if err := s.awgBindErr(ctx, o); err != nil {
		return err
	}
	bindErr := s.directBindErr(ctx, o)
	return s.fakeipWithConfig(ctx, "outbounds", func(c *RouterConfig) error {
		if bindErr != nil && !keepsBind(c, tag, o) {
			return bindErr
		}
		if err := s.rejectSubscriptionCompositeEdit(c, tag); err != nil {
			return err
		}
		if err := s.validateCompositeTag(ctx, tag, o); err != nil {
			return err
		}
		if err := s.validateCompositeMembers(ctx, o, c, orchestrator.SlotFakeIP); err != nil {
			return err
		}
		return c.UpdateCompositeOutbound(tag, o)
	})
}

// reservedCompositeTags — имена, которые нельзя давать композиту, хотя sing-box
// 1.13+ неявно объявляет только "direct": "block" и "dns" — бывшие встроенные
// выходы, и композит с таким тегом читался бы как встроенный.
var reservedCompositeTags = map[string]bool{"direct": true, "block": true, "dns": true}

// validateCompositeTag отклоняет тег группы, занятый выходом другого каталога:
// туннелем sing-box, AWG-выходом, композитом подписки или зарезервированным
// (direct/block/dns). Конфликт внутри своего слота ловит сам RouterConfig;
// пустой конфиг здесь оставляет в isKnownOutboundTag только чужие каталоги.
// Каталоги знают не всё (серверы подписок, прокси устройств, ручной слот),
// поэтому сверяемся и с outbound'ами включённых слотов, кроме своих двух.
// sing-box с одинаковым тегом в двух слотах не стартует (F732). oldTag —
// прежний тег при правке: неизменённый тег не перепроверяется.
func (s *ServiceImpl) validateCompositeTag(ctx context.Context, oldTag string, o Outbound) error {
	tag := strings.TrimSpace(o.Tag)
	if tag == "" || tag == oldTag {
		return nil
	}
	taken := reservedCompositeTags[tag] || s.isKnownOutboundTag(ctx, tag, NewEmptyConfig())
	if !taken && s.deps.Orch != nil {
		taken = s.deps.Orch.EnabledOutboundTags(orchestrator.SlotRouter, orchestrator.SlotFakeIP)[tag]
	}
	if taken {
		return fmt.Errorf("%w: %q", ErrOutboundTagConflict, tag)
	}
	return nil
}

// validateCompositeMembers отклоняет selector/urltest с member-тегами,
// которых нет ни в конфиге своего слота, ни в каталогах, ни среди выходов
// включённых слотов. Серверы подписки (sub-<id>-<hash> в 13-subscriptions.json)
// — обычные выходы: каталог композитов их не видит, слот — видит (#567).
// own исключается из слотов: правда по своему конфигу — это c, включая
// ещё не записанный черновик.
func (s *ServiceImpl) validateCompositeMembers(ctx context.Context, o Outbound, c *RouterConfig, own orchestrator.Slot) error {
	switch strings.ToLower(o.Type) {
	case "selector", "urltest", "fallback":
	default:
		return nil
	}
	var live map[string]bool
	if s.deps.Orch != nil {
		live = s.deps.Orch.EnabledOutboundTags(own)
	}
	var unknown []string
	for _, m := range o.Outbounds {
		if m == o.Tag || live[m] || s.isKnownOutboundTag(ctx, m, c) {
			continue
		}
		unknown = append(unknown, m)
	}
	if len(unknown) == 0 {
		return nil
	}
	return fmt.Errorf("%w: %s", ErrCompositeMemberUnknown, unknownMembersDetail(unknown))
}

// subMemberTag — сервер подписки: sub-<8 hex id>-<hash>.
var subMemberTag = regexp.MustCompile(`^sub-([0-9a-f]{8})-[0-9a-f]+$`)

// unknownMembersDetail — одна фраза вместо простыни тегов. Пачка серверов
// одной подписки схлопывается: «58 серверов подписки sub-40be7ea6…».
func unknownMembersDetail(tags []string) string {
	if id, ok := oneSubscriptionID(tags); ok && len(tags) >= 4 {
		return fmt.Sprintf("%d серверов подписки sub-%s нет в конфиге — откройте группу и выберите серверы заново", len(tags), id)
	}
	shown := tags
	tail := ""
	if len(tags) > 3 {
		shown = tags[:3]
		tail = fmt.Sprintf(" и ещё %d", len(tags)-3)
	}
	return fmt.Sprintf("%s%s нет в конфиге — выберите участников заново", strings.Join(shown, ", "), tail)
}

func oneSubscriptionID(tags []string) (string, bool) {
	if len(tags) == 0 {
		return "", false
	}
	id := ""
	for _, t := range tags {
		m := subMemberTag.FindStringSubmatch(t)
		if m == nil {
			return "", false
		}
		if id == "" {
			id = m[1]
		} else if id != m[1] {
			return "", false
		}
	}
	return id, true
}

// rejectSubscriptionCompositeEdit отказывает в правке группы, которой нет
// в этом слоте и которая принадлежит подписке. Иначе валидация членов
// перечисляет все серверы подписки как несуществующие.
func (s *ServiceImpl) rejectSubscriptionCompositeEdit(c *RouterConfig, tag string) error {
	for _, o := range c.Outbounds {
		if o.Tag == tag {
			return nil
		}
	}
	if s.deps.SubscriptionComposites == nil {
		return nil
	}
	for _, o := range s.deps.SubscriptionComposites.ListSubscriptionComposites() {
		if o.Tag == tag {
			return fmt.Errorf("%w: Группу «%s» меняют в разделе «Подписки»", ErrCompositeOwnedBySubscription, tag)
		}
	}
	return nil
}

func (s *ServiceImpl) FakeIPDeleteCompositeOutbound(ctx context.Context, tag string, force bool) error {
	return s.fakeipWithConfig(ctx, "outbounds", func(c *RouterConfig) error { return c.DeleteCompositeOutbound(tag, force) })
}

// ---------------------------------------------------------------------------
// FakeIPConfigService interface
// ---------------------------------------------------------------------------

// FakeIPConfigService is the isolated fakeip-tun config CRUD surface
// (SlotFakeIP), parallel to Service's tproxy CRUD (SlotRouter).
// Implemented by *ServiceImpl.
type FakeIPConfigService interface {
	// DNS servers
	FakeIPListDNSServers(ctx context.Context) ([]DNSServer, error)
	FakeIPAddDNSServer(ctx context.Context, srv DNSServer) error
	FakeIPUpdateDNSServer(ctx context.Context, tag string, srv DNSServer) error
	FakeIPDeleteDNSServer(ctx context.Context, tag string, force bool) error
	FakeIPMoveDNSServer(ctx context.Context, from, to int, expected *DNSServer) error

	// DNS rules
	FakeIPListDNSRules(ctx context.Context) ([]DNSRule, error)
	FakeIPAddDNSRule(ctx context.Context, r DNSRule) error
	FakeIPUpdateDNSRule(ctx context.Context, index int, r DNSRule, expected *DNSRule) error
	FakeIPDeleteDNSRule(ctx context.Context, index int, expected *DNSRule) error
	FakeIPMoveDNSRule(ctx context.Context, from, to int, expected *DNSRule) error

	// DNS globals
	FakeIPGetDNSGlobals(ctx context.Context) (final, strategy, timeout string, err error)
	FakeIPSetDNSGlobals(ctx context.Context, final, strategy, timeout string) error

	// Route rules
	FakeIPListRules(ctx context.Context) ([]Rule, error)
	FakeIPAddRule(ctx context.Context, r Rule) error
	FakeIPUpdateRule(ctx context.Context, index int, r Rule, expected *Rule) error
	FakeIPDeleteRule(ctx context.Context, index int, expected *Rule) error
	FakeIPMoveRule(ctx context.Context, from, to int, expected *Rule) error
	FakeIPBulkSetRuleOutbound(ctx context.Context, indices []int, outbound string, expected []Rule) error

	// Route final
	FakeIPSetRouteFinal(ctx context.Context, tag string) error

	// Rule sets
	FakeIPListRuleSets(ctx context.Context) ([]RuleSet, error)
	FakeIPAddRuleSet(ctx context.Context, rs RuleSet) error
	FakeIPUpdateRuleSet(ctx context.Context, tag string, rs RuleSet) error
	FakeIPDeleteRuleSet(ctx context.Context, tag string, force bool) error
	FakeIPBulkSetRuleSetDetour(ctx context.Context, tags []string, detour string) error

	// Composite outbounds
	FakeIPListCompositeOutbounds(ctx context.Context) ([]CompositeOutboundView, error)
	FakeIPAddCompositeOutbound(ctx context.Context, o Outbound) error
	FakeIPUpdateCompositeOutbound(ctx context.Context, tag string, o Outbound) error
	FakeIPDeleteCompositeOutbound(ctx context.Context, tag string, force bool) error
}

// Compile-time assertion: *ServiceImpl must satisfy FakeIPConfigService.
var _ FakeIPConfigService = (*ServiceImpl)(nil)
