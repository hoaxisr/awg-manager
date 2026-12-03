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

func (s *Service) isOutboundAvailable(ctx context.Context, target string) bool {
	target = strings.TrimSpace(target)
	if target == "" || target == "direct" || target == "block" || target == "dns" {
		return true
	}
	// Проверяем сущности нашего же слота 13-subscriptions.json:
	// селектор подписки живёт в слоте даже при Enabled=false (если есть члены);
	// сводная группа живёт в слоте, только когда Enabled=true и даёт >0 членов.
	if s.store != nil {
		for _, sub := range s.store.List() {
			if sub.SelectorTag == target {
				return len(sub.MemberTags) > 0
			}
			if slices.Contains(sub.MemberTags, target) {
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
				return err == nil && len(tags) > 0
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
	return "block", true, fmt.Sprintf("целевой выход %q сейчас недоступен (туннель остановлен) — трафик заблокирован до запуска", target)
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
// на oldTag через detour, на newTag и перематериализует слот подписок.
func (s *Service) RenameDetourTarget(ctx context.Context, oldTag, newTag string) error {
	oldTag = strings.TrimSpace(oldTag)
	newTag = strings.TrimSpace(newTag)
	if oldTag == "" || newTag == "" || oldTag == newTag {
		return nil
	}
	var updatedSubs []string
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
			updated, uErr := s.store.Update(sub.ID, UpdatePatch{Detour: &nt})
			if uErr != nil {
				mu.Unlock()
				return uErr
			}
			if rErr := s.rematerializeMembersBind(ctx, updated, false, false, false, false); rErr != nil {
				ot := oldTag
				_, _ = s.store.Update(sub.ID, UpdatePatch{Detour: &ot})
				mu.Unlock()
				return rErr
			}
			mu.Unlock()
			updatedSubs = append(updatedSubs, sub.ID)
		}
	}
	if s.groups != nil {
		s.groupMu.Lock()
		defer s.groupMu.Unlock()
		groupChanged := false
		for _, g := range s.groups.List() {
			if g.Detour != oldTag {
				continue
			}
			nt := newTag
			if _, err := s.groups.Update(g.ID, GroupUpdatePatch{Detour: &nt}); err != nil {
				return err
			}
			groupChanged = true
		}
		if groupChanged {
			if err := s.withTx(func() error { return s.reloadWithGroups(ctx) }); err != nil {
				ot := oldTag
				for _, g := range s.groups.List() {
					if g.Detour == newTag {
						_, _ = s.groups.Update(g.ID, GroupUpdatePatch{Detour: &ot})
					}
				}
				return err
			}
		}
	}
	_ = updatedSubs
	return nil
}

// ReconcileCascadeDetours синхронизирует материализованный detour в
// 13-subscriptions.json (живой тег ↔ "block") для всех подписок и сводных
// групп с заданным Detour после запуска или остановки внешних туннелей.
func (s *Service) ReconcileCascadeDetours(ctx context.Context) error {
	if s.mutator == nil {
		return nil
	}
	slotByTag := make(map[string]string)
	for _, ob := range s.mutator.SubscriptionOutbounds() {
		if t := outboundTag(ob); t != "" {
			d, _ := ob["detour"].(string)
			slotByTag[t] = d
		}
	}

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
			wantDetour, _, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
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
			if needsRemat {
				rErr := s.rematerializeMembersBind(ctx, sub, false, false, false, false)
				mu.Unlock()
				if rErr != nil {
					return rErr
				}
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
			wantDetour, _, _ := s.resolveEffectiveDetour(ctx, g.Detour)
			prefix := aggMemberClonePrefix(g)
			for tag, cur := range slotByTag {
				if strings.HasPrefix(tag, prefix) && cur != wantDetour {
					groupNeedsRebuild = true
					break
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
	slotByTag := make(map[string]string)
	for _, ob := range s.mutator.SubscriptionOutbounds() {
		if t := outboundTag(ob); t != "" {
			d, _ := ob["detour"].(string)
			slotByTag[t] = d
		}
	}
	declared := s.mutator.DeclaredOutboundTags()
	for _, sub := range s.store.List() {
		if sub.Detour == "" {
			continue
		}
		wantDetour, _, _ := s.resolveEffectiveDetour(ctx, sub.Detour)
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
		if needs {
			subCopy := sub
			_ = s.stageMemberRematerialize(ctx, &subCopy, false, false, false, false)
		}
	}
}
