package subscription

import (
	"context"
	"encoding/json"
	"fmt"
	"hash/fnv"
	"slices"
	"strings"
)

// EdgeOverride передаёт в граф зависимостей желаемый список исходящих
// тегов для заданного Tag (используется для проверок циклов сводных групп и
// деградировавших в "block" подписок).
type EdgeOverride struct {
	Tag     string
	Targets []string
}

// SetDetourValidator подключает проверку целевого outbound-тега и циклов при
// сохранении detour на подписке или сводной группе.
func (s *Service) SetDetourValidator(v DetourValidator) { s.detourValidator = v }

// SetOutboundAvailability задаёт проверку доступности внешнего тега (из
// других слотов: 15-awg, 16-awg3, 10-tunnels, 20-router) для fail-closed
// деградации в "block" при остановленном целевом AWG-туннеле.
func (s *Service) SetOutboundAvailability(fn func(ctx context.Context, tag string) bool) {
	s.outboundAvailable = fn
}

// SetGraphChecker задаёт глобальную проверку графа зависимостей при изменении
// состава или detour сводной группы.
func (s *Service) SetGraphChecker(fn func(overrides []EdgeOverride) error) {
	s.graphChecker = fn
}

type routeRuleInspector interface {
	SubscriptionRouteRules() []map[string]any
}

func (s *Service) isOutboundAvailable(ctx context.Context, target string) bool {
	return s.isOutboundAvailableVisited(ctx, target, map[string]bool{})
}

func (s *Service) isOutboundAvailableVisited(ctx context.Context, target string, visited map[string]bool) bool {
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
	// Проверяем сущности нашего же слота 13-subscriptions.json:
	// селектор подписки живёт в слоте даже при Enabled=false (если есть члены);
	// сводная группа живёт в слоте, только когда Enabled=true и даёт >0 членов.
	if s.store != nil {
		for _, sub := range s.store.List() {
			if sub.SelectorTag == target {
				if len(sub.MemberTags) == 0 {
					return false
				}
				if d := strings.TrimSpace(sub.Detour); d != "" {
					return s.isOutboundAvailableVisited(ctx, d, visited)
				}
				return true
			}
			if slices.Contains(sub.MemberTags, target) {
				if d := strings.TrimSpace(sub.Detour); d != "" {
					return s.isOutboundAvailableVisited(ctx, d, visited)
				}
				return true
			}
		}
	}
	if s.groups != nil {
		for _, g := range s.groups.List() {
			if g.Tag == target {
				if !g.Enabled {
					return false
				}
				tags, err := s.resolveGroupTags(g, nil)
				if err != nil || len(tags) == 0 {
					return false
				}
				if d := strings.TrimSpace(g.Detour); d != "" {
					return s.isOutboundAvailableVisited(ctx, d, visited)
				}
				return true
			}
		}
	}
	if s.outboundAvailable != nil {
		return s.outboundAvailable(ctx, target)
	}
	return true
}

func (s *Service) resolveEffectiveDetour(ctx context.Context, target string) (effective string, degraded bool, reason string) {
	target = strings.TrimSpace(target)
	if target == "" {
		return "", false, ""
	}
	if s.isOutboundAvailable(ctx, target) {
		return target, false, ""
	}
	return "", true, fmt.Sprintf("целевой выход %q сейчас недоступен (туннель остановлен) — входящий трафик заблокирован (reject) до запуска", target)
}

// EgressStatus сообщает, деградировал ли каскадный detour подписки в "block"
// из-за остановленного/недоступного целевого туннеля.
func (s *Service) EgressStatus(ctx context.Context, sub Subscription) (degraded bool, reason string) {
	_, degraded, reason = s.resolveEffectiveDetour(ctx, sub.Detour)
	return degraded, reason
}

// GroupEgressStatus сообщает статус каскада для сводной группы подписок.
func (s *Service) GroupEgressStatus(ctx context.Context, g AggregateGroup) (degraded bool, reason string) {
	_, degraded, reason = s.resolveEffectiveDetour(ctx, g.Detour)
	return degraded, reason
}

// DesiredDetourOverrides возвращает актуальные желаемые рёбра зависимостей
// всех подписок и сводных групп (учитывая оригинальный sub.Detour даже
// во время временной деградации в "block").
func (s *Service) DesiredDetourOverrides() []EdgeOverride {
	var out []EdgeOverride
	if s.store != nil {
		for _, sub := range s.store.List() {
			if d := strings.TrimSpace(sub.Detour); d != "" {
				for _, m := range sub.MemberTags {
					out = append(out, EdgeOverride{Tag: m, Targets: []string{d}})
				}
			}
		}
	}
	if s.groups != nil {
		for _, g := range s.groups.List() {
			if !g.Enabled {
				continue
			}
			tags, err := s.resolveGroupTags(g, nil)
			if err != nil || len(tags) == 0 {
				continue
			}
			if d := strings.TrimSpace(g.Detour); d != "" {
				var cloneTags []string
				for _, mt := range tags {
					ct := aggMemberCloneTag(g, mt)
					cloneTags = append(cloneTags, ct)
					out = append(out, EdgeOverride{Tag: ct, Targets: []string{d}})
				}
				out = append(out, EdgeOverride{Tag: g.Tag, Targets: cloneTags})
			} else if strings.TrimSpace(g.BindInterface) != "" {
				var cloneTags []string
				for _, mt := range tags {
					cloneTags = append(cloneTags, aggMemberCloneTag(g, mt))
				}
				out = append(out, EdgeOverride{Tag: g.Tag, Targets: cloneTags})
			} else {
				out = append(out, EdgeOverride{Tag: g.Tag, Targets: tags})
			}
		}
	}
	return out
}

// SubscriptionsReferencing возвращает человекочитаемые описания подписок и
// сводных групп, у которых detour указывает на один из переданных тегов.
func (s *Service) SubscriptionsReferencing(tags ...string) []string {
	want := make(map[string]bool, len(tags))
	for _, t := range tags {
		if t = strings.TrimSpace(t); t != "" {
			want[t] = true
		}
	}
	if len(want) == 0 {
		return nil
	}
	var refs []string
	if s.store != nil {
		for _, sub := range s.store.List() {
			if want[sub.Detour] {
				name := sub.Label
				if name == "" {
					name = sub.SelectorTag
				}
				refs = append(refs, fmt.Sprintf("подписка %q (%s)", name, sub.SelectorTag))
			}
		}
	}
	if s.groups != nil {
		for _, g := range s.groups.List() {
			if want[g.Detour] {
				name := g.Label
				if name == "" {
					name = g.Tag
				}
				refs = append(refs, fmt.Sprintf("сводная группа %q (%s)", name, g.Tag))
			}
		}
	}
	return refs
}

// RenameDetourTarget обновляет все подписки и сводные группы, ссылающиеся
// на oldTag через detour, на newTag и перематериализует слот подписок
// единым батчем с полным откатом при любом сбое.
func (s *Service) RenameDetourTarget(ctx context.Context, oldTag, newTag string) error {
	oldTag = strings.TrimSpace(oldTag)
	newTag = strings.TrimSpace(newTag)
	if oldTag == "" || newTag == "" || oldTag == newTag {
		return nil
	}

	var updatedSubs []string
	rollbackSubs := func() {
		ot := oldTag
		for i := len(updatedSubs) - 1; i >= 0; i-- {
			subID := updatedSubs[i]
			mu := s.lockSub(subID)
			mu.Lock()
			_, _ = s.store.Update(subID, UpdatePatch{Detour: &ot})
			mu.Unlock()
		}
	}

	if s.store != nil {
		for _, sub := range s.store.List() {
			if sub.Detour != oldTag {
				continue
			}
			mu := s.lockSub(sub.ID)
			mu.Lock()
			cur, gErr := s.store.Get(sub.ID)
			if gErr != nil || cur.Detour != oldTag {
				mu.Unlock()
				continue
			}
			nt := newTag
			if _, uErr := s.store.Update(sub.ID, UpdatePatch{Detour: &nt}); uErr != nil {
				mu.Unlock()
				rollbackSubs()
				return uErr
			}
			mu.Unlock()
			updatedSubs = append(updatedSubs, sub.ID)
		}
	}

	var updatedGroups []string
	if s.groups != nil {
		s.groupMu.Lock()
		rollbackGroupsLocked := func() {
			ot := oldTag
			for i := len(updatedGroups) - 1; i >= 0; i-- {
				_, _ = s.groups.Update(updatedGroups[i], GroupUpdatePatch{Detour: &ot})
			}
		}
		for _, g := range s.groups.List() {
			if g.Detour != oldTag {
				continue
			}
			nt := newTag
			if _, err := s.groups.Update(g.ID, GroupUpdatePatch{Detour: &nt}); err != nil {
				rollbackGroupsLocked()
				s.groupMu.Unlock()
				rollbackSubs()
				return err
			}
			updatedGroups = append(updatedGroups, g.ID)
		}
		if len(updatedSubs) == 0 && len(updatedGroups) == 0 {
			s.groupMu.Unlock()
			return nil
		}
		err := s.withTx(func() error {
			for _, subID := range updatedSubs {
				sub, gErr := s.store.Get(subID)
				if gErr != nil {
					s.mutator.Rollback()
					return gErr
				}
				if rErr := s.stageMemberRematerialize(ctx, sub, true, false, false, true); rErr != nil {
					s.mutator.Rollback()
					return rErr
				}
			}
			if err := s.reloadWithGroups(ctx); err != nil {
				s.mutator.Rollback()
				return err
			}
			return nil
		})
		if err != nil {
			rollbackGroupsLocked()
			s.groupMu.Unlock()
			rollbackSubs()
			return err
		}
		s.groupMu.Unlock()
		return nil
	}

	if len(updatedSubs) == 0 {
		return nil
	}
	err := s.withTx(func() error {
		for _, subID := range updatedSubs {
			sub, gErr := s.store.Get(subID)
			if gErr != nil {
				s.mutator.Rollback()
				return gErr
			}
			if rErr := s.stageMemberRematerialize(ctx, sub, true, false, false, true); rErr != nil {
				s.mutator.Rollback()
				return rErr
			}
		}
		if err := s.reloadWithGroups(ctx); err != nil {
			s.mutator.Rollback()
			return err
		}
		return nil
	})
	if err != nil {
		rollbackSubs()
		return err
	}
	return nil
}

func snapshotSlotState(m ConfigMutator) (detourByTag, typeByTag map[string]string, rejectByInbound map[string]bool, hasRuleInfo bool) {
	detourByTag = make(map[string]string)
	typeByTag = make(map[string]string)
	for _, ob := range m.SubscriptionOutbounds() {
		if t := outboundTag(ob); t != "" {
			d, _ := ob["detour"].(string)
			detourByTag[t] = d
			typ, _ := ob["type"].(string)
			typeByTag[t] = typ
		}
	}
	rejectByInbound = make(map[string]bool)
	if ri, ok := m.(routeRuleInspector); ok {
		hasRuleInfo = true
		for _, r := range ri.SubscriptionRouteRules() {
			if in, _ := r["inbound"].(string); in != "" {
				if act, _ := r["action"].(string); act == "reject" {
					rejectByInbound[in] = true
				}
			}
		}
	}
	return
}

func expectedGroupOutboundType(mode SubscriptionMode, degraded bool) string {
	if degraded {
		return "selector"
	}
	switch mode {
	case ModeURLTest:
		return "urltest"
	case ModeFallback:
		return "fallback"
	default:
		return "selector"
	}
}

// ReconcileCascadeDetours синхронизирует материализованный detour, тип группы и
// правило inbound (action: "reject" ↔ outbound) в 13-subscriptions.json
// для всех подписок и сводных групп после запуска или остановки внешних туннелей.
func (s *Service) ReconcileCascadeDetours(ctx context.Context) error {
	if s.mutator == nil {
		return nil
	}
	slotByTag, typeByTag, rejectByInbound, hasRuleInfo := snapshotSlotState(s.mutator)

	if s.store != nil {
		for _, item := range s.store.List() {
			if item.Detour == "" {
				continue
			}
			mu := s.lockSub(item.ID)
			mu.Lock()
			sub, err := s.store.Get(item.ID)
			if err != nil || sub.Detour == "" {
				mu.Unlock()
				continue
			}
			wantDetour, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
			needsRemat := false
			for _, m := range sub.MemberTags {
				if cur, ok := slotByTag[m]; ok && cur != wantDetour {
					needsRemat = true
					break
				}
			}
			if !needsRemat {
				for _, o := range slotOrphans(sub, s.mutator.DeclaredOutboundTags(), sub.MemberTags, nil) {
					if cur, ok := slotByTag[o]; ok && cur != wantDetour {
						needsRemat = true
						break
					}
				}
			}
			if !needsRemat && len(sub.MemberTags) > 0 {
				if curType, ok := typeByTag[sub.SelectorTag]; ok && curType != expectedGroupOutboundType(sub.EffectiveMode(), degraded) {
					needsRemat = true
				}
			}
			if !needsRemat && hasRuleInfo && sub.ListenPort != 0 {
				if rejectByInbound[sub.InboundTag] != degraded {
					needsRemat = true
				}
			}
			if needsRemat {
				rErr := s.rematerializeMembersBind(ctx, sub, true, false, false, true)
				mu.Unlock()
				if rErr != nil {
					return rErr
				}
				slotByTag, typeByTag, rejectByInbound, hasRuleInfo = snapshotSlotState(s.mutator)
				continue
			}
			mu.Unlock()
		}
	}

	if s.groups != nil {
		s.groupMu.Lock()
		defer s.groupMu.Unlock()
		groupNeedsRebuild := false
		for _, g := range s.groups.List() {
			if !g.Enabled || g.Detour == "" {
				continue
			}
			wantDetour, degraded, _ := s.resolveEffectiveDetour(ctx, g.Detour)
			prefix := aggMemberClonePrefix(g)
			for tag, cur := range slotByTag {
				if strings.HasPrefix(tag, prefix) && cur != wantDetour {
					groupNeedsRebuild = true
					break
				}
			}
			if !groupNeedsRebuild {
				if curType, ok := typeByTag[g.Tag]; ok && curType != expectedGroupOutboundType(g.EffectiveMode(), degraded) {
					groupNeedsRebuild = true
				}
			}
			if !groupNeedsRebuild && hasRuleInfo && g.ListenPort != 0 {
				if rejectByInbound[g.InboundTag] != degraded {
					groupNeedsRebuild = true
				}
			}
			if groupNeedsRebuild {
				break
			}
		}
		if groupNeedsRebuild {
			if err := s.withTx(func() error { return s.reloadWithGroups(ctx) }); err != nil {
				return err
			}
		}
	}
	return nil
}

func aggMemberClonePrefix(g AggregateGroup) string {
	short := g.ID
	if len(short) > 8 {
		short = short[:8]
	}
	return "aggm-" + short + "-"
}

func aggMemberCloneTag(g AggregateGroup, memberTag string) string {
	h := fnv.New32a()
	_, _ = h.Write([]byte(memberTag))
	return fmt.Sprintf("%s%08x", aggMemberClonePrefix(g), h.Sum32())
}

func cloneMapJSON(src map[string]any) ([]byte, error) {
	return json.Marshal(src)
}

// stageOwnCascadeDependents выравнивает в уже открытом батче detour для
// подписок внутри слота 13-subscriptions.json, чья каскадная цель
// (например, сводная группа agg-*) только что изменила доступность.
func (s *Service) stageOwnCascadeDependents(ctx context.Context) {
	if s.mutator == nil || s.store == nil {
		return
	}
	slotByTag, typeByTag, rejectByInbound, hasRuleInfo := snapshotSlotState(s.mutator)
	declared := s.mutator.DeclaredOutboundTags()
	for _, sub := range s.store.List() {
		if sub.Detour == "" {
			continue
		}
		wantDetour, degraded, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
		needs := false
		for _, m := range sub.MemberTags {
			if cur, ok := slotByTag[m]; ok && cur != wantDetour {
				needs = true
				break
			}
		}
		if !needs {
			for _, o := range slotOrphans(&sub, declared, sub.MemberTags, nil) {
				if cur, ok := slotByTag[o]; ok && cur != wantDetour {
					needs = true
					break
				}
			}
		}
		if !needs && len(sub.MemberTags) > 0 {
			if curType, ok := typeByTag[sub.SelectorTag]; ok && curType != expectedGroupOutboundType(sub.EffectiveMode(), degraded) {
				needs = true
			}
		}
		if !needs && hasRuleInfo && sub.ListenPort != 0 {
			if rejectByInbound[sub.InboundTag] != degraded {
				needs = true
			}
		}
		if needs {
			subCopy := sub
			_ = s.stageMemberRematerialize(ctx, &subCopy, true, false, false, true)
		}
	}
}
