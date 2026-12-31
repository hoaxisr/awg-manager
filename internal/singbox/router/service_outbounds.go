package router

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// IsOutboundTagInUse reports whether tag is already occupied by any outbound
// catalog visible to singbox-router.
func (s *ServiceImpl) IsOutboundTagInUse(ctx context.Context, tag string) bool {
	cfg, err := s.loadRouterConfig()
	if err != nil {
		cfg = NewEmptyConfig()
	}
	return s.isKnownOutboundTag(ctx, tag, cfg)
}

// RenameExternalOutboundTag rewrites references to a base outbound owned by
// another producer (for example a single sing-box tunnel in 10-tunnels.json).
// It updates both live/disabled router config and the pending draft, if any.
func (s *ServiceImpl) RenameExternalOutboundTag(ctx context.Context, oldTag, newTag string) error {
	oldTag = strings.TrimSpace(oldTag)
	newTag = strings.TrimSpace(newTag)
	if oldTag == "" || newTag == "" || oldTag == newTag {
		return nil
	}
	// Settings-side references: QoS classes target outbound tags too and must
	// follow the rename.
	if err := s.renameQoSClassOutbound(oldTag, newTag); err != nil {
		return err
	}
	if s.deps.Orch == nil {
		return s.withConfig(ctx, "all", func(c *RouterConfig) error {
			c.renameOutboundReferences(oldTag, newTag)
			return nil
		})
	}

	configDir := s.deps.Orch.ConfigDir()
	activePath := filepath.Join(configDir, "20-router.json")
	disabledPath := filepath.Join(configDir, "disabled", "20-router.json")
	pendingPath := filepath.Join(configDir, "pending", "20-router.json")
	changed, fakeipChanged := false, false

	if data, ok, err := s.rewriteRouterConfigOutboundRefs(orchestrator.SlotRouter, activePath, oldTag, newTag); err != nil {
		return err
	} else if ok {
		if err := s.deps.Orch.Save(orchestrator.SlotRouter, data); err != nil {
			return err
		}
		changed = true
	}
	if data, ok, err := s.rewriteRouterConfigOutboundRefs(orchestrator.SlotRouter, disabledPath, oldTag, newTag); err != nil {
		return err
	} else if ok {
		if err := storage.AtomicWrite(disabledPath, data); err != nil {
			return err
		}
		changed = true
	}
	if data, ok, err := s.rewriteRouterConfigOutboundRefs(orchestrator.SlotRouter, pendingPath, oldTag, newTag); err != nil {
		return err
	} else if ok {
		if err := s.deps.Orch.SaveDraft(orchestrator.SlotRouter, data); err != nil {
			return err
		}
		s.emitStagingEvent("staged")
		changed = true
	}
	// 21-fakeip.json: члены композитов и правила fakeip-слота ссылаются на
	// те же внешние теги — без переписи ссылка повисает и валит enable
	// fakeip-tun кросс-слот валидацией (#567). Та же тройка локаций.
	fakeipActive := filepath.Join(configDir, "21-fakeip.json")
	fakeipDisabled := filepath.Join(configDir, "disabled", "21-fakeip.json")
	fakeipPending := filepath.Join(configDir, "pending", "21-fakeip.json")
	if data, ok, err := s.rewriteRouterConfigOutboundRefs(orchestrator.SlotFakeIP, fakeipActive, oldTag, newTag); err != nil {
		return err
	} else if ok {
		// Через Orch.Save: активный слот мерджится в живой конфиг — запись
		// должна взвести debounced reload (как router-ветка выше).
		if err := s.deps.Orch.Save(orchestrator.SlotFakeIP, data); err != nil {
			return err
		}
		fakeipChanged = true
	}
	if data, ok, err := s.rewriteRouterConfigOutboundRefs(orchestrator.SlotFakeIP, fakeipDisabled, oldTag, newTag); err != nil {
		return err
	} else if ok {
		if err := storage.AtomicWrite(fakeipDisabled, data); err != nil {
			return err
		}
		fakeipChanged = true
	}
	if data, ok, err := s.rewriteRouterConfigOutboundRefs(orchestrator.SlotFakeIP, fakeipPending, oldTag, newTag); err != nil {
		return err
	} else if ok {
		if err := storage.AtomicWrite(fakeipPending, data); err != nil {
			return err
		}
		fakeipChanged = true
	}
	if fakeipChanged {
		s.emitFakeIPEvent("outbounds")
	}
	if changed {
		if cfg, err := s.loadRouterConfig(); err == nil {
			s.emitCfgEvent("all", s.ruleSetMaterializer().restoreConfig(cfg))
		}
	}
	return nil
}

func (s *ServiceImpl) rewriteRouterConfigOutboundRefs(slot orchestrator.Slot, path, oldTag, newTag string) ([]byte, bool, error) {
	raw, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, false, nil
		}
		return nil, false, err
	}
	cfg := NewEmptyConfig()
	if err := json.Unmarshal(raw, cfg); err != nil {
		return nil, false, fmt.Errorf("parse %s: %w", path, err)
	}
	if len(cfg.outboundReferences(oldTag)) == 0 {
		return nil, false, nil
	}
	// Смена outbound меняет отпечаток правила — названия переходят на новый.
	s.attachRuleLabels(slot, cfg)
	cfg.renameOutboundReferences(oldTag, newTag)
	if err := s.saveRuleLabels(slot, cfg); err != nil {
		return nil, false, err
	}
	data, err := json.MarshalIndent(cfg, "", "  ")
	if err != nil {
		return nil, false, err
	}
	return data, true, nil
}

func (s *ServiceImpl) ListCompositeOutbounds(ctx context.Context) ([]CompositeOutboundView, error) {
	cfg, err := s.loadRouterConfig()
	if err != nil {
		return nil, err
	}
	return s.compositeOutboundViews(cfg), nil
}

// compositeOutboundViews — группы конфига и группы подписок: этот вид отдаёт
// запрос списка и несёт событие singbox-router:outbounds.
func (s *ServiceImpl) compositeOutboundViews(cfg *RouterConfig) []CompositeOutboundView {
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
	return out
}

func (s *ServiceImpl) AddCompositeOutbound(ctx context.Context, o Outbound) error {
	if err := s.awgBindErr(ctx, o); err != nil {
		return err
	}
	if strings.EqualFold(o.Type, "direct") {
		if err := s.validateBindInterface(ctx, o.BindInterface); err != nil {
			return err
		}
	}
	return s.withConfig(ctx, "outbounds", func(c *RouterConfig) error {
		if err := s.validateCompositeTag(ctx, "", o); err != nil {
			return err
		}
		if err := s.validateCompositeMembers(ctx, o, c, orchestrator.SlotRouter); err != nil {
			return err
		}
		return c.AddCompositeOutbound(o)
	})
}

func (s *ServiceImpl) UpdateCompositeOutbound(ctx context.Context, tag string, o Outbound) error {
	// Без исключения keepsBind: прежняя привязка к туннелю тоже не правится.
	if err := s.awgBindErr(ctx, o); err != nil {
		return err
	}
	bindErr := s.directBindErr(ctx, o)
	if err := s.withConfig(ctx, "outbounds", func(c *RouterConfig) error {
		if bindErr != nil && !keepsBind(c, tag, o) {
			return bindErr
		}
		if err := s.rejectSubscriptionCompositeEdit(c, tag); err != nil {
			return err
		}
		if err := s.validateCompositeTag(ctx, tag, o); err != nil {
			return err
		}
		if err := s.validateCompositeMembers(ctx, o, c, orchestrator.SlotRouter); err != nil {
			return err
		}
		return c.UpdateCompositeOutbound(tag, o)
	}); err != nil {
		return err
	}
	// A rename rewrites config references (renameOutboundReferences inside
	// UpdateCompositeOutbound); mirror it for settings-side references.
	if newTag := strings.TrimSpace(o.Tag); newTag != "" && newTag != tag {
		if err := s.renameQoSClassOutbound(tag, newTag); err != nil {
			s.appLog.Warn("qos-classes", tag, "rename outbound in QoS classes: "+err.Error())
		}
	}
	return nil
}

// SetCompositeOutboundMembers заменяет состав группы tag, не трогая прочие
// поля, — правка участников без пересылки всей записи (MCP). Чтение и запись
// в одном withConfig, как у SetDNSServerDetour. Порядок members сохраняется:
// fallback идёт по нему. Default селектора, выпавший из нового состава,
// переходит на первого участника — как форма при пустом default.
func (s *ServiceImpl) SetCompositeOutboundMembers(ctx context.Context, tag string, members []string) error {
	return s.withConfig(ctx, "outbounds", func(c *RouterConfig) error {
		i := slices.IndexFunc(c.Outbounds, func(o Outbound) bool { return o.Tag == tag })
		if i < 0 {
			return fmt.Errorf("%w: %q", ErrOutboundNotFound, tag)
		}
		o := c.Outbounds[i]
		switch o.Type {
		case "selector", "urltest", "fallback":
		default:
			return fmt.Errorf("%w: outbound %q типа %q — не группа участников", ErrOutboundInvalid, tag, o.Type)
		}
		o.Outbounds = slices.Clone(members)
		if o.Type == "selector" && o.Default != "" && !slices.Contains(members, o.Default) && len(members) > 0 {
			o.Default = members[0]
		}
		if err := s.validateCompositeMembers(ctx, o, c, orchestrator.SlotRouter); err != nil {
			return err
		}
		return c.UpdateCompositeOutbound(tag, o)
	})
}

// directBindErr — вердикт проверки bind_interface для direct; nil у прочих
// типов. Считается ДО мутатора: проверка ходит в NDMS.
func (s *ServiceImpl) directBindErr(ctx context.Context, o Outbound) error {
	if !strings.EqualFold(o.Type, "direct") {
		return nil
	}
	return s.validateBindInterface(ctx, o.BindInterface)
}

// awgBindErr отклоняет direct на интерфейс AWG-туннеля (D1): признак —
// членство в каталоге awgoutbounds, выход через туннель живёт только в
// 15-awg.json. Каталог не ответил — отказ лишь по прежним префиксам имён
// туннелей (кроме отмеченных сторонних): WAN сохраняется как обычно.
func (s *ServiceImpl) awgBindErr(ctx context.Context, o Outbound) error {
	if !strings.EqualFold(o.Type, "direct") || o.BindInterface == "" || s.deps.AWGInterfaces == nil {
		return nil
	}
	names, err := s.deps.AWGInterfaces(ctx)
	if err == nil {
		if slices.Contains(names, o.BindInterface) {
			return fmt.Errorf("%w: %q", ErrBindAWGIface, o.BindInterface)
		}
		return nil
	}
	if IsTunnelIfaceName(o.BindInterface) && !slices.Contains(s.foreignIfaces(), o.BindInterface) {
		return fmt.Errorf("%w: %q (каталог AWG недоступен: %v)", ErrBindAWGIface, o.BindInterface, err)
	}
	return nil
}

// IsTunnelIfaceName — прежние префиксы имён AWG/WireGuard-туннелей; нужен
// только как запасной признак, когда каталог awgoutbounds не ответил.
func IsTunnelIfaceName(name string) bool {
	n := strings.ToLower(name)
	for _, p := range []string{"opkgtun", "awgm", "awg", "wg", "wireguard", "nwg"} {
		if strings.HasPrefix(n, p) {
			return true
		}
	}
	return false
}

// keepsBind — запись tag в c уже direct с тем же bind_interface. Однажды
// принятую привязку Update не перепроверяет: интерфейс мог пропасть из списка
// (VPN отключён), и переименование outbound'а от этого ломаться не должно
// (#961). Решается по конфигу, который мутатор и запишет.
func keepsBind(c *RouterConfig, tag string, o Outbound) bool {
	for _, e := range c.Outbounds {
		if e.Tag == tag {
			return strings.EqualFold(e.Type, "direct") && e.BindInterface == o.BindInterface
		}
	}
	return false
}

func (s *ServiceImpl) DeleteCompositeOutbound(ctx context.Context, tag string, force bool) error {
	// Settings-side references (QoS classes) are invisible to the config's own
	// reference scan — guard them the same way.
	if !force {
		if refs := s.qosClassesReferencing(tag); len(refs) > 0 {
			return fmt.Errorf("%w: %q referenced by %s", ErrOutboundReferenced, tag, strings.Join(refs, ", "))
		}
	}
	if err := s.withConfig(ctx, "outbounds", func(c *RouterConfig) error { return c.DeleteCompositeOutbound(tag, force) }); err != nil {
		return err
	}
	if force {
		// Force-delete DISABLES (not deletes) referencing classes so the UI
		// shows them off instead of silently losing user configuration.
		if err := s.disableQoSClassesForOutbound(tag); err != nil {
			s.appLog.Warn("qos-classes", tag, "disable QoS classes after outbound delete: "+err.Error())
		}
	}
	return nil
}

// RulesReferencing returns the indices of route rules whose outbound
// equals tag. Used by tunnel.Service.Delete to refuse deletions that
// would orphan references in router rules.
func (s *ServiceImpl) RulesReferencing(tag string) []int {
	cfg, err := s.loadRouterConfig()
	if err != nil || cfg == nil {
		return nil
	}
	return cfg.rulesReferencingOutbound(tag)
}

// OutboundsBoundTo — места outbound'ов с bind_interface == iface во всех
// копиях слотов роутера и fakeip (активной, disabled/, pending/). Защита
// удаления AWG-туннеля: привязка к исчезнувшему интерфейсу ломала бы выход
// молча. Копия не прочитана или битая — ошибка (защита отказывает).
func (s *ServiceImpl) OutboundsBoundTo(iface string) ([]string, error) {
	dir := s.configDir()
	if iface == "" || dir == "" {
		return nil, nil
	}
	var out []string
	for _, rel := range routerSlotCopies {
		data, err := os.ReadFile(filepath.Join(dir, rel))
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return nil, fmt.Errorf("read %s: %w", rel, err)
		}
		var cfg struct {
			Outbounds []Outbound `json:"outbounds"`
		}
		if err := json.Unmarshal(data, &cfg); err != nil {
			return nil, fmt.Errorf("parse %s: %w", rel, err)
		}
		for _, o := range cfg.Outbounds {
			if o.BindInterface == iface {
				out = append(out, fmt.Sprintf("%s: outbounds[%q]", rel, o.Tag))
			}
		}
	}
	return out, nil
}

// OutboundReferenceLocations returns human-readable locations in the
// router config that reference tag, EXCLUDING route.rules[...] (covered
// by RulesReferencing). Used by the tunnel-delete guard to refuse
// deletion of a tunnel still referenced via composite member, route
// final, dns detour, or rule_set download_detour.
func (s *ServiceImpl) OutboundReferenceLocations(tag string) []string {
	var out []string
	if cfg, err := s.loadRouterConfig(); err == nil && cfg != nil {
		out = append(out, cfg.outboundReferencesExcludingRules(tag)...)
	}
	// fakeip-слот ссылается на те же внешние теги (члены композитов, правила,
	// route.final) — без учёта guard позволял удалить туннель и оставить
	// висячего члена, валящего enable fakeip-tun (#567). Правила здесь идут
	// строками, а не индексами: RulesReferencing — контракт про router-слот.
	if fcfg, err := s.loadFakeIPConfig(); err == nil && fcfg != nil {
		for _, i := range fcfg.rulesReferencingOutbound(tag) {
			out = append(out, fmt.Sprintf("[fakeip] route.rules[%d]", i))
		}
		for _, loc := range fcfg.outboundReferencesExcludingRules(tag) {
			out = append(out, "[fakeip] "+loc)
		}
	}
	return out
}
