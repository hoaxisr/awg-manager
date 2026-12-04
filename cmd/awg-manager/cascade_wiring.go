package main

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

type cascadeRefChecker struct {
	sub *subscription.Service
	op  *singbox.Operator
}

func (c *cascadeRefChecker) SubscriptionsReferencing(tag string) []string {
	if c == nil || c.sub == nil {
		return nil
	}
	return c.sub.SubscriptionsReferencing(tag)
}

func (c *cascadeRefChecker) TunnelsReferencing(tag string) []string {
	if c == nil || c.op == nil {
		return nil
	}
	return c.op.TunnelsReferencing(tag)
}

func (c *cascadeRefChecker) HasAny(tag string) bool {
	if c == nil {
		return false
	}
	return len(c.SubscriptionsReferencing(tag)) > 0 || len(c.TunnelsReferencing(tag)) > 0
}

type externalOutboundRenamer interface {
	IsOutboundTagInUse(ctx context.Context, tag string) bool
	RenameExternalOutboundTag(ctx context.Context, oldTag, newTag string) error
}

type cascadeOutboundRenamer struct {
	router   externalOutboundRenamer
	sub      *subscription.Service
	tagInUse func(ctx context.Context, tag string) bool
}

func (r *cascadeOutboundRenamer) IsOutboundTagInUse(ctx context.Context, tag string) bool {
	if r.router != nil && r.router.IsOutboundTagInUse(ctx, tag) {
		return true
	}
	if r.tagInUse != nil && r.tagInUse(ctx, tag) {
		return true
	}
	return false
}

func (r *cascadeOutboundRenamer) RenameExternalOutboundTag(ctx context.Context, oldTag, newTag string) error {
	if r.router != nil {
		if err := r.router.RenameExternalOutboundTag(ctx, oldTag, newTag); err != nil {
			return err
		}
	}
	if r.sub != nil {
		if err := r.sub.RenameDetourTarget(ctx, oldTag, newTag); err != nil {
			if r.router != nil {
				_ = r.router.RenameExternalOutboundTag(context.Background(), newTag, oldTag)
			}
			return err
		}
	}
	return nil
}

func (a *app) cascadeTagInUse(ctx context.Context, tag string) bool {
	tag = strings.TrimSpace(tag)
	if tag == "" {
		return false
	}
	if a.subStore != nil {
		for _, sub := range a.subStore.List() {
			if sub.SelectorTag == tag || slices.Contains(sub.MemberTags, tag) || slices.Contains(sub.OrphanTags, tag) {
				return true
			}
		}
	}
	if a.subGroupStore != nil {
		for _, g := range a.subGroupStore.List() {
			if g.Tag == tag {
				return true
			}
		}
	}
	if a.awg3Store != nil {
		if list, err := a.awg3Store.List(); err == nil {
			for _, rec := range list {
				if rec.Tag == tag {
					return true
				}
			}
		}
	}
	if a.awgoutboundsSvc != nil {
		if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
			for _, t := range tags {
				if t.Tag == tag {
					return true
				}
			}
		}
	}
	if a.sbOrch != nil {
		if a.sbOrch.EnabledOutboundTags()[tag] {
			return true
		}
	}
	return false
}

func (a *app) cascadeDesiredOverrides() []singboxorch.OutboundEdgeOverride {
	var out []singboxorch.OutboundEdgeOverride
	if a.subSvc != nil {
		for _, ov := range a.subSvc.DesiredDetourOverrides() {
			out = append(out, singboxorch.OutboundEdgeOverride{
				Tag:     ov.Tag,
				Targets: ov.Targets,
			})
		}
	}
	if a.singboxOp != nil {
		for tag, targets := range a.singboxOp.DesiredDetourOverrides() {
			out = append(out, singboxorch.OutboundEdgeOverride{
				Tag:     tag,
				Targets: targets,
			})
		}
	}
	return out
}

func (a *app) checkCascadeGraph(subOverrides []subscription.EdgeOverride) error {
	if a.sbOrch == nil {
		return nil
	}
	overrides := make([]singboxorch.OutboundEdgeOverride, 0, len(subOverrides)+16)
	overriddenTags := make(map[string]bool, len(subOverrides))
	for _, ov := range subOverrides {
		overriddenTags[ov.Tag] = true
		overrides = append(overrides, singboxorch.OutboundEdgeOverride{
			Tag:     ov.Tag,
			Targets: ov.Targets,
		})
	}
	for _, ov := range a.cascadeDesiredOverrides() {
		if overriddenTags[ov.Tag] {
			continue
		}
		overrides = append(overrides, ov)
	}
	return a.sbOrch.CheckGraphOverrides(overrides...)
}

func (a *app) cascadeOutboundAvailable(ctx context.Context, target string) bool {
	return a.cascadeOutboundAvailableVisited(ctx, target, map[string]bool{})
}

func (a *app) cascadeOutboundAvailableVisited(ctx context.Context, target string, visited map[string]bool) bool {
	target = strings.TrimSpace(target)
	if target == "" || target == "direct" || target == "dns" {
		return true
	}
	if target == "block" {
		return false
	}
	if visited[target] {
		return false
	}
	visited[target] = true
	if a.subStore != nil {
		for _, sub := range a.subStore.List() {
			if sub.SelectorTag == target {
				if len(sub.MemberTags) == 0 {
					return false
				}
				if d := strings.TrimSpace(sub.Detour); d != "" {
					return a.cascadeOutboundAvailableVisited(ctx, d, visited)
				}
				return true
			}
			if slices.Contains(sub.MemberTags, target) {
				if d := strings.TrimSpace(sub.Detour); d != "" {
					return a.cascadeOutboundAvailableVisited(ctx, d, visited)
				}
				return true
			}
		}
	}
	if a.subGroupStore != nil && a.subSvc != nil {
		for _, g := range a.subGroupStore.List() {
			if g.Tag == target {
				if !g.Enabled {
					return false
				}
				members, err := a.subSvc.ResolveGroupMembers(g)
				if err != nil || len(members) == 0 {
					return false
				}
				if d := strings.TrimSpace(g.Detour); d != "" {
					return a.cascadeOutboundAvailableVisited(ctx, d, visited)
				}
				return true
			}
		}
	}
	if a.awgoutboundsSvc != nil {
		if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
			for _, t := range tags {
				if t.Tag == target {
					return true
				}
			}
		}
	}
	if _, ok := strings.CutPrefix(target, "awg-sys-"); ok {
		// Системные WG попадают в 15-awg.json только когда интерфейс поднят.
		return false
	}
	if id, ok := strings.CutPrefix(target, "awg-"); ok {
		if a.awgStore != nil && a.awgStore.Exists(id) {
			return false
		}
	}
	if a.singboxOp != nil {
		if desired := a.singboxOp.DesiredDetourOverrides()[target]; len(desired) > 0 {
			for _, upstream := range desired {
				if !a.cascadeOutboundAvailableVisited(ctx, upstream, visited) {
					return false
				}
			}
		}
	}
	if a.sbOrch != nil && a.sbOrch.EnabledOutboundTags()[target] {
		return true
	}
	return false
}

// isCascadeTargetDegraded сообщает deviceproxy, деградировал ли выбранный выход
// (его целевой detour недоступен — прямой или транзитивный).
func (a *app) isCascadeTargetDegraded(ctx context.Context, tag string) bool {
	tag = strings.TrimSpace(tag)
	if tag == "" || tag == "direct" || tag == "dns" {
		return false
	}
	if a.subStore != nil {
		for _, sub := range a.subStore.List() {
			if sub.SelectorTag == tag || slices.Contains(sub.MemberTags, tag) {
				return sub.Detour != "" && !a.cascadeOutboundAvailable(ctx, sub.Detour)
			}
		}
	}
	if a.subGroupStore != nil {
		for _, g := range a.subGroupStore.List() {
			if g.Tag == tag {
				return g.Detour != "" && !a.cascadeOutboundAvailable(ctx, g.Detour)
			}
		}
	}
	if a.singboxOp != nil {
		if desired := a.singboxOp.DesiredDetourOverrides()[tag]; len(desired) > 0 {
			for _, upstream := range desired {
				if !a.cascadeOutboundAvailable(ctx, upstream) {
					return true
				}
			}
		}
	}
	return false
}

type cascadeDetourValidator struct {
	app *app
}

func (v *cascadeDetourValidator) ValidateDetour(ctx context.Context, sourceTags []string, target string) error {
	target = strings.TrimSpace(target)
	if target == "" {
		return nil
	}
	if target == "block" || target == "dns" || strings.HasPrefix(target, "dns-awg-") {
		return fmt.Errorf("%w: исходящий тег %q нельзя использовать для каскадного подключения", subscription.ErrDetourNotSelectable, target)
	}
	for _, sTag := range sourceTags {
		if sTag == target {
			return fmt.Errorf("%w: нельзя замкнуть выход %q сам на себя", subscription.ErrDetourNotSelectable, target)
		}
	}
	if !v.isSelectableTarget(ctx, target) {
		return fmt.Errorf("%w: исходящий узел %q не найден", subscription.ErrDetourNotSelectable, target)
	}
	if v.app.sbOrch != nil && len(sourceTags) > 0 {
		if err := v.app.sbOrch.CheckOutboundDetour(sourceTags, target, v.app.cascadeDesiredOverrides()...); err != nil {
			return fmt.Errorf("%w: %v", subscription.ErrDetourNotSelectable, err)
		}
	}
	return nil
}

func (v *cascadeDetourValidator) isSelectableTarget(ctx context.Context, target string) bool {
	if target == "direct" {
		return true
	}
	a := v.app
	if a.awgStore != nil {
		if id, ok := strings.CutPrefix(target, "awg-"); ok && a.awgStore.Exists(id) {
			return true
		}
	}
	if a.awgoutboundsSvc != nil {
		if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
			for _, t := range tags {
				if t.Tag == target {
					return true
				}
			}
		}
	}
	if a.awg3Store != nil {
		if list, err := a.awg3Store.List(); err == nil {
			for _, rec := range list {
				if rec.Tag == target {
					return true
				}
			}
		}
	}
	if a.singboxOp != nil {
		if tuns, err := a.singboxOp.ListTunnels(ctx); err == nil {
			for _, t := range tuns {
				if t.Tag == target {
					return true
				}
			}
		}
	}
	if a.subStore != nil {
		for _, sub := range a.subStore.List() {
			if sub.SelectorTag == target {
				return true
			}
		}
	}
	if a.subGroupStore != nil {
		for _, g := range a.subGroupStore.List() {
			if g.Tag == target {
				return true
			}
		}
	}
	if a.sbOrch != nil && a.sbOrch.EnabledOutboundTags()[target] {
		return true
	}
	return false
}

func (a *app) reconcileCascadeDetours(ctx context.Context) error {
	if a.sbOrch != nil {
		defer a.sbOrch.HoldReloads()()
	}
	var errs []error
	if a.singboxOp != nil {
		if err := a.singboxOp.ReconcileCascadeDetours(ctx); err != nil {
			errs = append(errs, err)
		}
	}
	if a.subSvc != nil {
		if err := a.subSvc.ReconcileCascadeDetours(ctx); err != nil {
			errs = append(errs, err)
		}
	}
	if a.deviceProxySvc != nil {
		if err := a.deviceProxySvc.ApplyInstances(ctx); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}

func (a *app) listEgressOptions(ctx context.Context, q api.EgressOptionsQuery) (api.EgressOptionsData, error) {
	data := api.EgressOptionsData{
		Interfaces:         []api.EgressInterfaceOptionDTO{},
		AWG:                []api.EgressTargetOptionDTO{},
		Tunnels:            []api.EgressTargetOptionDTO{},
		Subscriptions:      []api.EgressTargetOptionDTO{},
		SubscriptionGroups: []api.EgressTargetOptionDTO{},
	}

	if a.routerSvc != nil {
		ifaces, err := a.routerSvc.ListBindableInterfaces(ctx)
		if err != nil {
			return data, err
		}
		for _, iface := range ifaces {
			data.Interfaces = append(data.Interfaces, api.EgressInterfaceOptionDTO{
				Name:    iface.Name,
				Label:   iface.Label,
				Up:      iface.Up,
				Foreign: iface.Foreign,
				Absent:  iface.Absent,
			})
		}
	}

	excludeSet := map[string]bool{}
	var sourceTags []string
	if q.Exclude != "" {
		for _, part := range strings.Split(q.Exclude, ",") {
			if p := strings.TrimSpace(part); p != "" {
				excludeSet[p] = true
				sourceTags = append(sourceTags, p)
			}
		}
	}
	if q.ExcludeSub != "" && a.subStore != nil {
		if sub, err := a.subStore.Get(q.ExcludeSub); err == nil {
			if sub.SelectorTag != "" {
				excludeSet[sub.SelectorTag] = true
				sourceTags = append(sourceTags, sub.SelectorTag)
			}
			sourceTags = append(sourceTags, sub.MemberTags...)
		}
	}

	memberSubSet := map[string]bool{}
	if q.HasMemberParam {
		for _, id := range q.MemberSubIDs {
			memberSubSet[id] = true
		}
	} else if q.Exclude != "" && a.subGroupStore != nil {
		for _, g := range a.subGroupStore.List() {
			if g.Tag == q.Exclude {
				for _, id := range g.UseSubscriptionIDs {
					memberSubSet[id] = true
				}
				break
			}
		}
	}

	cyclic := map[string]string{}
	if a.sbOrch != nil && len(sourceTags) > 0 {
		cyclic = a.sbOrch.CyclicDetourTargets(sourceTags, a.cascadeDesiredOverrides()...)
	}

	liveAWG := map[string]struct{ iface, label, kind string }{}
	if a.awgoutboundsSvc != nil {
		if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
			for _, t := range tags {
				liveAWG[t.Tag] = struct{ iface, label, kind string }{t.Iface, t.Label, t.Kind}
			}
		}
	}

	seenAWG := map[string]bool{}
	if a.awgStore != nil {
		if tuns, err := a.awgStore.List(); err == nil {
			for _, tun := range tuns {
				tag := "awg-" + tun.ID
				if excludeSet[tag] {
					continue
				}
				seenAWG[tag] = true
				_, isRunning := liveAWG[tag]
				label := tun.Name
				if label == "" {
					label = tun.ID
				}
				item := api.EgressTargetOptionDTO{
					Tag:      tag,
					Label:    label,
					Kind:     "managed",
					Subtitle: awgKernelIface(&tun),
					Running:  isRunning,
					Enabled:  true,
				}
				if reason, cyc := cyclic[tag]; cyc {
					item.Disabled = true
					item.DisabledReason = "Создаст цикл: " + reason
				}
				data.AWG = append(data.AWG, item)
			}
		}
	}
	for tag, meta := range liveAWG {
		if seenAWG[tag] || excludeSet[tag] {
			continue
		}
		seenAWG[tag] = true
		label := meta.label
		if label == "" {
			label = tag
		}
		item := api.EgressTargetOptionDTO{
			Tag:      tag,
			Label:    label,
			Kind:     meta.kind,
			Subtitle: meta.iface,
			Running:  true,
			Enabled:  true,
		}
		if reason, cyc := cyclic[tag]; cyc {
			item.Disabled = true
			item.DisabledReason = "Создаст цикл: " + reason
		}
		data.AWG = append(data.AWG, item)
	}
	if a.awg3Store != nil {
		if recs, err := a.awg3Store.List(); err == nil {
			for _, rec := range recs {
				if seenAWG[rec.Tag] || excludeSet[rec.Tag] {
					continue
				}
				item := api.EgressTargetOptionDTO{
					Tag:      rec.Tag,
					Label:    rec.Tag,
					Kind:     "awg3",
					Subtitle: "AWG3",
					Running:  true,
					Enabled:  true,
				}
				if reason, cyc := cyclic[rec.Tag]; cyc {
					item.Disabled = true
					item.DisabledReason = "Создаст цикл: " + reason
				}
				data.AWG = append(data.AWG, item)
			}
		}
	}
	sort.Slice(data.AWG, func(i, j int) bool {
		if data.AWG[i].Label != data.AWG[j].Label {
			return data.AWG[i].Label < data.AWG[j].Label
		}
		return data.AWG[i].Tag < data.AWG[j].Tag
	})

	if a.singboxOp != nil {
		if tuns, err := a.singboxOp.ListTunnels(ctx); err == nil {
			for _, t := range tuns {
				if excludeSet[t.Tag] {
					continue
				}
				sub := strings.ToUpper(t.Protocol)
				if t.Server != "" && t.Port > 0 {
					sub = fmt.Sprintf("%s · %s:%d", strings.ToUpper(t.Protocol), t.Server, t.Port)
				}
				if t.KernelInterface != "" {
					sub = t.KernelInterface + " · " + sub
				}
				item := api.EgressTargetOptionDTO{
					Tag:      t.Tag,
					Label:    t.Tag,
					Kind:     "tunnel",
					Subtitle: sub,
					Running:  t.Running,
					Enabled:  true,
				}
				if reason, cyc := cyclic[t.Tag]; cyc {
					item.Disabled = true
					item.DisabledReason = "Создаст цикл: " + reason
				}
				data.Tunnels = append(data.Tunnels, item)
			}
		}
	}

	proxyEnabled := a.settingsStore == nil || a.settingsStore.IsSingboxNDMSProxyEnabled()
	if a.subStore != nil {
		for _, sub := range a.subStore.List() {
			if excludeSet[sub.SelectorTag] {
				continue
			}
			label := sub.Label
			if label == "" {
				label = sub.SelectorTag
			}
			subDesc := fmt.Sprintf("%d серв.", len(sub.MemberTags))
			if proxyEnabled && sub.ProxyIndex >= 0 {
				subDesc = fmt.Sprintf("t2s%d · %s", sub.ProxyIndex, subDesc)
			}
			item := api.EgressTargetOptionDTO{
				Tag:      sub.SelectorTag,
				Label:    label,
				Kind:     "subscription",
				Subtitle: subDesc,
				Running:  len(sub.MemberTags) > 0,
				Enabled:  sub.Enabled,
			}
			switch {
			case memberSubSet[sub.ID]:
				item.Disabled = true
				item.DisabledReason = "Подписка входит в состав этой сводной группы"
			case len(sub.MemberTags) == 0:
				item.Disabled = true
				item.DisabledReason = "В подписке нет ни одного сервера"
			default:
				if reason, cyc := cyclic[sub.SelectorTag]; cyc {
					item.Disabled = true
					item.DisabledReason = "Создаст цикл: " + reason
				}
			}
			data.Subscriptions = append(data.Subscriptions, item)
		}
	}

	if a.subGroupStore != nil {
		for _, g := range a.subGroupStore.List() {
			if excludeSet[g.Tag] {
				continue
			}
			memberCount := 0
			if a.subSvc != nil {
				if members, err := a.subSvc.ResolveGroupMembers(g); err == nil {
					memberCount = len(members)
				}
			}
			label := g.Label
			if label == "" {
				label = g.Tag
			}
			grpDesc := fmt.Sprintf("%d серв.", memberCount)
			if proxyEnabled && g.ProxyIndex >= 0 {
				grpDesc = fmt.Sprintf("t2s%d · %s", g.ProxyIndex, grpDesc)
			}
			item := api.EgressTargetOptionDTO{
				Tag:      g.Tag,
				Label:    label,
				Kind:     "group",
				Subtitle: grpDesc,
				Running:  g.Enabled && memberCount > 0,
				Enabled:  g.Enabled,
			}
			if reason, cyc := cyclic[g.Tag]; cyc {
				item.Disabled = true
				item.DisabledReason = "Создаст цикл: " + reason
			}
			data.SubscriptionGroups = append(data.SubscriptionGroups, item)
		}
	}

	return data, nil
}

// resolveDetourIface возвращает реальный идентификатор интерфейса (nwg7,
// t2s8 и т.п.) для выбранного тега каскада; если интерфейса у цели нет
// (например, custom outbound или отключён NDMS Proxy), возвращает сам тег.
func (a *app) resolveDetourIface(ctx context.Context, detour string) string {
	detour = strings.TrimSpace(detour)
	if detour == "" || detour == "direct" || detour == "block" || detour == "dns" {
		return detour
	}
	if a.awgoutboundsSvc != nil {
		if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
			for _, t := range tags {
				if t.Tag == detour && strings.TrimSpace(t.Iface) != "" {
					return strings.TrimSpace(t.Iface)
				}
			}
		}
	}
	if id, ok := strings.CutPrefix(detour, "awg-"); ok && !strings.HasPrefix(detour, "awg-sys-") && a.awgStore != nil {
		if tuns, err := a.awgStore.List(); err == nil {
			for _, tun := range tuns {
				if tun.ID == id {
					if iface := strings.TrimSpace(awgKernelIface(&tun)); iface != "" {
						return iface
					}
					break
				}
			}
		}
	}
	if a.singboxOp != nil {
		if tuns, err := a.singboxOp.ListTunnels(ctx); err == nil {
			for _, t := range tuns {
				if t.Tag == detour {
					if t.KernelInterface != "" {
						return t.KernelInterface
					}
					return t.Tag
				}
			}
		}
	}
	proxyEnabled := a.settingsStore == nil || a.settingsStore.IsSingboxNDMSProxyEnabled()
	if a.subStore != nil {
		for _, sub := range a.subStore.List() {
			if sub.SelectorTag == detour {
				if proxyEnabled && sub.ProxyIndex >= 0 {
					return fmt.Sprintf("t2s%d", sub.ProxyIndex)
				}
				if sub.InboundTag != "" {
					return sub.InboundTag
				}
				return sub.SelectorTag
			}
		}
	}
	if a.subGroupStore != nil {
		for _, g := range a.subGroupStore.List() {
			if g.Tag == detour {
				if proxyEnabled && g.ProxyIndex >= 0 {
					return fmt.Sprintf("t2s%d", g.ProxyIndex)
				}
				if g.InboundTag != "" {
					return g.InboundTag
				}
				return g.Tag
			}
		}
	}
	return detour
}

// ResolveFetchTransport определяет сетевой транспорт для скачивания URL подписки
// через её выбранный BindInterface или Detour (SO_BINDTODEVICE для интерфейсов
// роутера/AWG и локальный mixed proxy для туннелей/подписок/сводных групп
// sing-box). Останавливается с ошибкой, если цель выключена или это awg3.
func (a *app) ResolveFetchTransport(ctx context.Context, bindInterface, detour string) (subscription.EgressTransportSpec, error) {
	detour = strings.TrimSpace(detour)
	bindInterface = strings.TrimSpace(bindInterface)

	if detour != "" {
		if strings.HasPrefix(detour, "awg3-") {
			return subscription.EgressTransportSpec{}, fmt.Errorf("загрузка URL подписки через AWG3-endpoint %q не поддерживается", detour)
		}
		if id, ok := strings.CutPrefix(detour, "awg-"); ok && !strings.HasPrefix(detour, "awg-sys-") {
			var liveIface string
			if a.awgoutboundsSvc != nil {
				if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
					for _, t := range tags {
						if t.Tag == detour {
							liveIface = strings.TrimSpace(t.Iface)
							break
						}
					}
				}
			}
			var dnsServers []string
			var label string
			if a.awgStore != nil {
				if tuns, err := a.awgStore.List(); err == nil {
					for _, tun := range tuns {
						if tun.ID == id {
							label = tun.Name
							dnsServers = tunnel.ParseDNSList(tun.Interface.DNS)
							if liveIface == "" && strings.TrimSpace(awgKernelIface(&tun)) != "" {
								// Проверяем наличие ядра ниже; отсутствие liveIface означает остановку.
								label = tun.Name
							}
							break
						}
					}
				}
			}
			if liveIface == "" {
				if label == "" {
					label = detour
				}
				return subscription.EgressTransportSpec{}, fmt.Errorf("туннель %q остановлен — загрузка URL подписки через него невозможна", label)
			}
			return subscription.EgressTransportSpec{
				Interface:  liveIface,
				DNSServers: dnsServers,
			}, nil
		}
		if strings.HasPrefix(detour, "awg-sys-") {
			var liveIface string
			if a.awgoutboundsSvc != nil {
				if tags, err := a.awgoutboundsSvc.ListTags(ctx); err == nil {
					for _, t := range tags {
						if t.Tag == detour {
							liveIface = strings.TrimSpace(t.Iface)
							break
						}
					}
				}
			}
			if liveIface == "" {
				return subscription.EgressTransportSpec{}, fmt.Errorf("системный туннель %q не активен — загрузка URL подписки через него невозможна", detour)
			}
			if _, err := os.Stat(filepath.Join("/sys/class/net", liveIface)); err != nil {
				return subscription.EgressTransportSpec{}, fmt.Errorf("интерфейс %q туннеля %q не поднят", liveIface, detour)
			}
			return subscription.EgressTransportSpec{Interface: liveIface}, nil
		}

		// Остальные каскадные цели живут внутри sing-box и требуют запущенного ядра.
		if a.singboxOp == nil {
			return subscription.EgressTransportSpec{}, fmt.Errorf("sing-box не инициализирован")
		}
		if running, _ := a.singboxOp.IsRunning(); !running {
			return subscription.EgressTransportSpec{}, fmt.Errorf("ядро sing-box остановлено — загрузка URL подписки через %q невозможна", detour)
		}
		if tuns, err := a.singboxOp.ListTunnels(ctx); err == nil {
			for _, t := range tuns {
				if t.Tag == detour {
					if t.CascadeDegraded {
						return subscription.EgressTransportSpec{}, fmt.Errorf("туннель %q недоступен (целевой выход %q остановлен) — загрузка URL подписки через него невозможна", detour, t.Detour)
					}
					if !t.Running {
						return subscription.EgressTransportSpec{}, fmt.Errorf("туннель %q не запущен — загрузка URL подписки через него невозможна", detour)
					}
					if t.ListenPort <= 0 {
						return subscription.EgressTransportSpec{}, fmt.Errorf("у туннеля %q отсутствует локальный прокси-порт", detour)
					}
					return subscription.EgressTransportSpec{
						ProxyURL: fmt.Sprintf("http://127.0.0.1:%d", t.ListenPort),
					}, nil
				}
			}
		}
		if a.subStore != nil {
			for _, sub := range a.subStore.List() {
				if sub.SelectorTag == detour {
					if len(sub.MemberTags) == 0 || sub.ListenPort == 0 {
						return subscription.EgressTransportSpec{}, fmt.Errorf("подписка %q пуста или не имеет локального прокси-порта", detour)
					}
					if sub.Detour != "" && !a.cascadeOutboundAvailable(ctx, sub.Detour) {
						return subscription.EgressTransportSpec{}, fmt.Errorf("подписка %q недоступна (целевой выход %q остановлен) — загрузка URL подписки через неё невозможна", detour, sub.Detour)
					}
					return subscription.EgressTransportSpec{
						ProxyURL: fmt.Sprintf("http://127.0.0.1:%d", sub.ListenPort),
					}, nil
				}
			}
		}
		if a.subGroupStore != nil {
			for _, g := range a.subGroupStore.List() {
				if g.Tag == detour {
					if !g.Enabled || g.ListenPort == 0 {
						return subscription.EgressTransportSpec{}, fmt.Errorf("сводная группа %q выключена или не имеет локального прокси-порта", detour)
					}
					if g.Detour != "" && !a.cascadeOutboundAvailable(ctx, g.Detour) {
						return subscription.EgressTransportSpec{}, fmt.Errorf("сводная группа %q недоступна (целевой выход %q остановлен) — загрузка URL подписки через неё невозможна", detour, g.Detour)
					}
					if a.subSvc != nil {
						if members, mErr := a.subSvc.ResolveGroupMembers(g); mErr != nil || len(members) == 0 {
							return subscription.EgressTransportSpec{}, fmt.Errorf("в сводной группе %q нет доступных серверов", detour)
						}
					}
					return subscription.EgressTransportSpec{
						ProxyURL: fmt.Sprintf("http://127.0.0.1:%d", g.ListenPort),
					}, nil
				}
			}
		}
		return subscription.EgressTransportSpec{}, fmt.Errorf("целевой выход %q недоступен или не поддерживает загрузку URL подписки", detour)
	}

	if bindInterface != "" {
		iface, err := net.InterfaceByName(bindInterface)
		if err != nil || iface.Flags&net.FlagUp == 0 {
			return subscription.EgressTransportSpec{}, fmt.Errorf("исходящий интерфейс %q не поднят или отсутствует", bindInterface)
		}
		var dnsServers []string
		if a.dnsForDevice != nil {
			if dns, dErr := a.dnsForDevice(ctx, bindInterface); dErr == nil && len(dns) > 0 {
				dnsServers = dns
			}
		}
		return subscription.EgressTransportSpec{
			Interface:  bindInterface,
			DNSServers: dnsServers,
		}, nil
	}

	return subscription.EgressTransportSpec{}, fmt.Errorf("не выбран исходящий интерфейс или каскадный туннель")
}
