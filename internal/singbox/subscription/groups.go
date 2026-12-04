package subscription

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/singbox"
)

// groupTagRe — допустимый пользовательский outbound-тег группы (#572):
// латиница/цифры/._-, до 32 символов, первый символ — буква или цифра.
var groupTagRe = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$`)

// reservedGroupTags — теги, занятые системными outbound'ами sing-box.
var reservedGroupTags = map[string]struct{}{"direct": {}, "block": {}, "dns-out": {}}

// validateGroupTag проверяет формат пользовательского тега; коллизии со
// слотами вне подписок ловит sing-box check при Reload (rollback → 422).
func validateGroupTag(tag string) error {
	if !groupTagRe.MatchString(tag) {
		return fmt.Errorf("%w: недопустимый тег %q — латиница, цифры и ._-, до 32 символов, первый символ — буква или цифра", ErrValidation, tag)
	}
	if _, ok := reservedGroupTags[tag]; ok {
		return fmt.Errorf("%w: тег %q зарезервирован", ErrValidation, tag)
	}
	if strings.HasPrefix(tag, "sub-") || strings.HasPrefix(tag, "aggm-") {
		return fmt.Errorf("%w: префиксы \"sub-\" и \"aggm-\" зарезервированы", ErrValidation)
	}
	return nil
}

// groupTagConflict проверяет коллизии тега (и производного "<tag>-in") с
// selector/inbound/member-тегами существующих подписок.
func (s *Service) groupTagConflict(tag string) error {
	in := tag + "-in"
	for _, sub := range s.store.List() {
		if sub.SelectorTag == tag || sub.InboundTag == tag ||
			sub.SelectorTag == in || sub.InboundTag == in {
			return fmt.Errorf("%w: тег %q уже занят подпиской %q", ErrValidation, tag, sub.Label)
		}
		for _, m := range sub.Members {
			if m.Tag == tag || m.Tag == in {
				return fmt.Errorf("%w: тег %q уже занят сервером подписки %q", ErrValidation, tag, sub.Label)
			}
		}
	}
	return nil
}

// ErrGroupsDisabled возвращается Group-CRUD, когда GroupStore не подключён
// (SetGroupStore не вызывался — тесты / legacy bootstrap).
var ErrGroupsDisabled = errors.New("subscription: aggregate groups are not configured")

// ErrGroupSubscriptionNotFound возвращается Create/UpdateGroup, когда
// useSubscriptionIds ссылается на несуществующую подписку.
var ErrGroupSubscriptionNotFound = errors.New("subscription: группа ссылается на несуществующую подписку")

// SetGroupStore подключает хранилище сводных групп. Вызывается один раз
// при bootstrap; nil-store оставляет функциональность выключенной.
func (s *Service) SetGroupStore(gs *GroupStore) { s.groups = gs }

// ListGroups возвращает все сводные группы.
func (s *Service) ListGroups() []AggregateGroup {
	if s.groups == nil {
		return nil
	}
	return s.groups.List()
}

// GetGroup возвращает одну сводную группу.
func (s *Service) GetGroup(id string) (*AggregateGroup, error) {
	if s.groups == nil {
		return nil, ErrGroupsDisabled
	}
	return s.groups.Get(id)
}

// ResolveGroupMembers собирает членов группы в детерминированном порядке:
// useSubscriptionIds в сохранённом порядке → для каждой существующей и
// включённой подписки её Members в сохранённом порядке → тег попадает в
// группу, когда фильтр группы пропускает имя сервера. Повторные ID подписок
// схлопываются (member-теги в группе не дублируются).
func (s *Service) ResolveGroupMembers(g AggregateGroup) ([]MemberInfo, error) {
	flt, err := CompileMemberFilter(g.FilterInclude, g.FilterExclude)
	if err != nil {
		return nil, fmt.Errorf("subscription group: %w", err)
	}
	out := []MemberInfo{}
	seenSub := make(map[string]bool, len(g.UseSubscriptionIDs))
	for _, subID := range g.UseSubscriptionIDs {
		if seenSub[subID] {
			continue
		}
		seenSub[subID] = true
		sub, err := s.store.Get(subID)
		if err != nil || !sub.Enabled {
			continue // удалённая или выключенная подписка не участвует
		}
		for _, m := range sub.Members {
			if flt.Allows(m.Label) {
				out = append(out, m)
			}
		}
	}
	return out, nil
}

// stageGroups пересобирает outbound/inbound/route каждой сводной группы в
// текущем НЕзакоммиченном батче мутатора. Reload внутри НЕ вызывается —
// вызывающая сторона коммитит всё одним flush (один SIGHUP на операцию,
// группы всегда консистентны с подписками). overrides позволяет refresh-пути
// подставить свежую (ещё не записанную в store) членскую базу подписки.
func (s *Service) stageGroups(overrides map[string][]MemberInfo) {
	s.stageGroupsExcept(overrides, "")
}

// stageGroupsExcept — тело stageGroups с исключением одной группы по ID.
// Нужен DeleteGroup: во время teardown-reload строка группы ещё лежит в
// store (удаляется только после успешного коммита — retry-friendly), и без
// исключения пересборка вернула бы только что снятые сущности в тот же батч.
func (s *Service) stageGroupsExcept(overrides map[string][]MemberInfo, exceptID string) {
	if s.groups == nil {
		return
	}
	// Снимок текущих outbound'ов в слоте для клонирования членов групп
	// со своим egress (BindInterface / Detour).
	slotObs := s.mutator.SubscriptionOutbounds()
	byTag := make(map[string]map[string]any, len(slotObs))
	var declaredTags []string
	for _, ob := range slotObs {
		if t := outboundTag(ob); t != "" {
			declaredTags = append(declaredTags, t)
			byTag[t] = ob
		}
	}
	removeGroupClones := func(g AggregateGroup) {
		prefix := aggMemberClonePrefix(g)
		for _, t := range declaredTags {
			if strings.HasPrefix(t, prefix) {
				_ = s.mutator.RemoveOutbound(t)
			}
		}
	}

	for _, g := range s.groups.List() {
		if exceptID != "" && g.ID == exceptID {
			removeGroupClones(g)
			continue
		}
		// Старый group outbound снимаем всегда (идемпотентно): при пустом
		// разрешённом наборе он не должен остаться висеть в конфиге.
		_ = s.mutator.RemoveOutbound(g.Tag)
		removeGroupClones(g)
		if !g.Enabled {
			// Выключенная группа: outbound и route-правило снимаем, но
			// inbound оставляем — он держит занятым listen_port (иначе
			// AllocListenPort мог бы выдать его другой подписке/группе,
			// и повторное включение упёрлось бы в коллизию портов) и
			// структурно валиден без правила. Полный teardown inbound —
			// только в DeleteGroup.
			_ = s.mutator.RemoveRouteRule(g.InboundTag, g.Tag)
			if g.ListenPort != 0 {
				if err := s.mutator.AddInbound(g.InboundTag, BuildMixedInbound(g.InboundTag, g.ListenPort)); err != nil {
					s.logWarn("subscription-group", g.ID, "stage inbound (disabled group) failed: "+err.Error())
				}
			}
			continue
		}
		tags, err := s.resolveGroupTags(g, overrides)
		if err != nil {
			// Битый фильтр из руками отредактированного файла: не паникуем,
			// снимаем сущности группы и пишем warning.
			s.logWarn("subscription-group", g.ID, "skip group (bad filter): "+err.Error())
			_ = s.mutator.RemoveRouteRule(g.InboundTag, g.Tag)
			_ = s.mutator.RemoveInbound(g.InboundTag)
			continue
		}
		finalTags := tags
		degraded := false
		if strings.TrimSpace(g.BindInterface) != "" || strings.TrimSpace(g.Detour) != "" {
			var effectiveDetour, degradeReason string
			effectiveDetour, degraded, degradeReason = s.resolveEffectiveDetour(context.Background(), g.Detour)
			if degraded {
				s.logWarn("subscription-group-detour-degraded", g.ID, degradeReason)
			}
			clones := make([]string, 0, len(tags))
			for _, mt := range tags {
				srcOb, ok := byTag[mt]
				if !ok {
					continue
				}
				raw, mErr := cloneMapJSON(srcOb)
				if mErr != nil {
					continue
				}
				cloneTag := aggMemberCloneTag(g, mt)
				clearDetour := strings.TrimSpace(g.Detour) == "" || degraded
				mat := materializeMemberOutboundWithEgress(raw, cloneTag, g.BindInterface, effectiveDetour, clearDetour, false, s.logWarn)
				if err := s.mutator.AddOutbound(cloneTag, mat); err != nil {
					s.logWarn("subscription-group", g.ID, "stage cloned member failed: "+err.Error())
					continue
				}
				clones = append(clones, cloneTag)
			}
			finalTags = clones
		}
		if len(finalTags) == 0 {
			// Пустой selector/urltest sing-box отвергает — группу оставляем
			// в store (UI покажет «0 серверов»), но outbound не эмитим и
			// route-правило снимаем. Inbound сохраняем: он держит занятым
			// listen_port (иначе AllocListenPort мог бы выдать его другому)
			// и структурно валиден без правила.
			_ = s.mutator.RemoveRouteRule(g.InboundTag, g.Tag)
			if g.ListenPort != 0 {
				if err := s.mutator.AddInbound(g.InboundTag, BuildMixedInbound(g.InboundTag, g.ListenPort)); err != nil {
					s.logWarn("subscription-group", g.ID, "stage inbound (empty group) failed: "+err.Error())
				}
			}
			continue
		}
		if err := s.mutator.AddOutbound(g.Tag, BuildAggregateGroupOutboundWithCascade(g, finalTags, degraded)); err != nil {
			s.logWarn("subscription-group", g.ID, "stage outbound failed: "+err.Error())
			continue
		}
		if g.ListenPort != 0 {
			if err := s.mutator.AddInbound(g.InboundTag, BuildMixedInbound(g.InboundTag, g.ListenPort)); err != nil {
				// Inbound не встал (например, коллизия listen_port) —
				// route-правило без него ссылалось бы на несуществующий
				// inbound и валило бы весь flush. Outbound группы остаётся
				// (валиден сам по себе), точка входа появится после
				// устранения коллизии на следующей пересборке.
				s.logWarn("subscription-group", g.ID, "stage inbound failed: "+err.Error())
				continue
			}
			var ruleJSON []byte
			if degraded {
				ruleJSON = BuildRejectRouteRule(g.InboundTag)
			} else {
				ruleJSON = BuildRouteRule(g.InboundTag, g.Tag)
			}
			if err := s.mutator.AddRouteRule(ruleJSON); err != nil {
				s.logWarn("subscription-group", g.ID, "stage route rule failed: "+err.Error())
			}
		}
	}
}

// resolveGroupTags — теговая проекция ResolveGroupMembers с поддержкой
// overrides (subID → свежие члены, ещё не записанные в store).
func (s *Service) resolveGroupTags(g AggregateGroup, overrides map[string][]MemberInfo) ([]string, error) {
	flt, err := CompileMemberFilter(g.FilterInclude, g.FilterExclude)
	if err != nil {
		return nil, err
	}
	var tags []string
	seenSub := make(map[string]bool, len(g.UseSubscriptionIDs))
	for _, subID := range g.UseSubscriptionIDs {
		if seenSub[subID] {
			continue
		}
		seenSub[subID] = true
		sub, err := s.store.Get(subID)
		if err != nil || !sub.Enabled {
			continue // удалённая или выключенная подписка не участвует
		}
		members := sub.Members
		if ov, ok := overrides[subID]; ok {
			members = ov // свежий состав из идущего refresh (ещё не в store)
		}
		for _, m := range members {
			if flt.Allows(m.Label) {
				tags = append(tags, m.Tag)
			}
		}
	}
	return tags, nil
}

// reloadWithGroups — единая точка коммита для всех мутаций подписок:
// пересобирает сводные группы в том же батче и делает один Reload.
// ВНИМАНИЕ: вызывающий обязан держать txMu (withTx) — коммит работает с
// общим батчем адаптера и не должен пересекаться с другими операциями.
func (s *Service) reloadWithGroups(ctx context.Context) error {
	s.stageGroups(nil)
	s.stageOwnCascadeDependents(ctx)
	return s.mutator.Reload(ctx)
}

// validateGroupInput — общая валидация Create/UpdateGroup.
func (s *Service) validateGroupSubs(ids []string) error {
	for _, id := range ids {
		if _, err := s.store.Get(id); err != nil {
			return fmt.Errorf("%w: %s", ErrGroupSubscriptionNotFound, id)
		}
	}
	return nil
}

// validateGroupEgress проверяет взаимоисключаемость bindInterface/detour,
// корректность интерфейса/целевого detour и отсутствие цикла с входящими подписками.
func (s *Service) validateGroupEgress(ctx context.Context, gTag string, subIDs []string, bindIface, detour string) error {
	if bindIface != "" && detour != "" {
		return fmt.Errorf("%w: нельзя одновременно указать исходящий интерфейс и каскадный туннель (detour)", ErrInvalidInput)
	}
	if err := validateBindInterfaceOptional(ctx, s.bindValidator, bindIface); err != nil {
		return fmt.Errorf("subscription group: %w", err)
	}
	if detour != "" {
		for _, sid := range subIDs {
			sub, err := s.store.Get(sid)
			if err != nil {
				continue
			}
			if sub.SelectorTag == detour || slices.Contains(sub.MemberTags, detour) {
				return fmt.Errorf("%w: нельзя направить сводную группу через входящую в неё подписку %q", ErrInvalidInput, sub.Label)
			}
		}
		var srcTags []string
		if gTag != "" {
			srcTags = []string{gTag}
		}
		if err := validateDetourOptional(ctx, s.detourValidator, srcTags, detour); err != nil {
			return fmt.Errorf("subscription group: %w", err)
		}
	}
	return nil
}

func (s *Service) checkGroupGraphCycle(g AggregateGroup, memberTags []string) error {
	if s.graphChecker == nil || !g.Enabled || len(memberTags) == 0 {
		return nil
	}
	overrides := s.DesiredDetourOverrides()
	filtered := make([]EdgeOverride, 0, len(overrides)+len(memberTags)+1)
	clonePrefix := aggMemberClonePrefix(g)
	for _, ov := range overrides {
		if ov.Tag == g.Tag || strings.HasPrefix(ov.Tag, clonePrefix) {
			continue
		}
		filtered = append(filtered, ov)
	}
	if d := strings.TrimSpace(g.Detour); d != "" {
		clones := make([]string, 0, len(memberTags))
		for _, mt := range memberTags {
			ct := aggMemberCloneTag(g, mt)
			clones = append(clones, ct)
			filtered = append(filtered, EdgeOverride{Tag: ct, Targets: []string{d}})
		}
		filtered = append(filtered, EdgeOverride{Tag: g.Tag, Targets: clones})
	} else if strings.TrimSpace(g.BindInterface) != "" {
		clones := make([]string, 0, len(memberTags))
		for _, mt := range memberTags {
			clones = append(clones, aggMemberCloneTag(g, mt))
		}
		filtered = append(filtered, EdgeOverride{Tag: g.Tag, Targets: clones})
	} else {
		filtered = append(filtered, EdgeOverride{Tag: g.Tag, Targets: memberTags})
	}
	return s.graphChecker(filtered)
}

// CreateGroup создаёт сводную группу: валидация, alloc listen-port, alloc
// ProxyN (когда глобальный тумблер включён), материализация + один Reload.
// Зеркалит Service.Create по rollback-семантике: при неудаче частично
// созданные сущности снимаются и строка удаляется из store.
func (s *Service) CreateGroup(ctx context.Context, in GroupCreateInput) (*AggregateGroup, error) {
	if s.groups == nil {
		return nil, ErrGroupsDisabled
	}
	if strings.TrimSpace(in.Label) == "" {
		return nil, errors.New("subscription: название группы не может быть пустым")
	}
	if in.Tag != "" {
		if err := validateGroupTag(in.Tag); err != nil {
			return nil, err
		}
		if err := s.groupTagConflict(in.Tag); err != nil {
			return nil, err
		}
	}
	if _, err := CompileMemberFilter(in.FilterInclude, in.FilterExclude); err != nil {
		return nil, fmt.Errorf("subscription: %w", err)
	}
	if err := s.validateGroupSubs(in.UseSubscriptionIDs); err != nil {
		return nil, err
	}
	in.BindInterface = strings.TrimSpace(in.BindInterface)
	in.Detour = strings.TrimSpace(in.Detour)
	if err := s.validateGroupEgress(ctx, in.Tag, in.UseSubscriptionIDs, in.BindInterface, in.Detour); err != nil {
		return nil, err
	}
	// Сериализуем с Create подписок: allocation сканирует без резервирования
	// (та же семантика, что и у подписок — issue #287).
	s.createMu.Lock()
	defer s.createMu.Unlock()
	s.groupMu.Lock()
	defer s.groupMu.Unlock()

	g, err := s.groups.Create(in)
	if err != nil {
		return nil, err
	}
	port, err := s.mutator.AllocListenPort()
	if err != nil {
		s.groups.Delete(g.ID)
		return nil, fmt.Errorf("subscription group: alloc listen port: %w", err)
	}
	if err := s.groups.SetListenPort(g.ID, port); err != nil {
		s.groups.Delete(g.ID)
		return nil, err
	}
	proxyIdx := -1
	if s.proxyEnabled() {
		idx, err := s.mutator.AllocProxyIndex(ctx)
		if err != nil {
			s.groups.Delete(g.ID)
			return nil, fmt.Errorf("subscription group: alloc proxy index: %w", err)
		}
		if err := s.groups.SetProxyIndex(g.ID, idx); err != nil {
			s.groups.Delete(g.ID)
			return nil, err
		}
		// Откат сносит ProxyN только созданный этой командой (F574): индекс
		// мог занять чужой, ещё не видимый ProxyN.
		ours, err := s.mutator.CreateProxy(ctx, idx, int(port), g.Label)
		if ours {
			proxyIdx = idx
		}
		if err != nil {
			if ours {
				_ = s.mutator.RemoveProxy(ctx, idx, g.Label)
			}
			s.groups.Delete(g.ID)
			return nil, fmt.Errorf("subscription group: register NDMS proxy: %w", err)
		}
	}

	// Stage (пересборка групп) + Reload и Rollback-компенсация — одна
	// txMu-секция: параллельная операция не должна закоммитить наш
	// полу-staged батч, а наш Rollback — сбросить её staged-мутации.
	if err := s.withTx(func() error {
		if err := s.reloadWithGroups(ctx); err != nil {
			s.mutator.Rollback()
			return err
		}
		return nil
	}); err != nil {
		if proxyIdx >= 0 {
			_ = s.mutator.RemoveProxy(ctx, proxyIdx, g.Label)
		}
		s.groups.Delete(g.ID)
		return nil, fmt.Errorf("subscription group: materialize: %w", err)
	}

	final, err := s.groups.Get(g.ID)
	if err != nil {
		return nil, err
	}
	s.logInfo("subscription-group-create", g.ID, fmt.Sprintf("created mode=%s subs=%d listen_port=%d proxy_index=%d", final.EffectiveMode(), len(final.UseSubscriptionIDs), final.ListenPort, final.ProxyIndex))
	return final, nil
}

// UpdateGroup применяет частичный патч и пере-материализует группу
// (stage + один Reload). Смена label пробрасывается в описание NDMS Proxy.
func (s *Service) UpdateGroup(ctx context.Context, id string, patch GroupUpdatePatch) (*AggregateGroup, error) {
	if s.groups == nil {
		return nil, ErrGroupsDisabled
	}
	s.groupMu.Lock()
	defer s.groupMu.Unlock()

	current, err := s.groups.Get(id)
	if err != nil {
		return nil, err
	}
	if patch.Label != nil && strings.TrimSpace(*patch.Label) == "" {
		return nil, errors.New("subscription: название группы не может быть пустым")
	}
	if patch.FilterInclude != nil || patch.FilterExclude != nil {
		newInclude, newExclude := current.FilterInclude, current.FilterExclude
		if patch.FilterInclude != nil {
			newInclude = *patch.FilterInclude
		}
		if patch.FilterExclude != nil {
			newExclude = *patch.FilterExclude
		}
		if _, err := CompileMemberFilter(newInclude, newExclude); err != nil {
			return nil, fmt.Errorf("subscription: %w", err)
		}
	}
	if patch.UseSubscriptionIDs != nil {
		if err := s.validateGroupSubs(*patch.UseSubscriptionIDs); err != nil {
			return nil, err
		}
	}
	if patch.BindInterface != nil && patch.Detour != nil {
		if strings.TrimSpace(*patch.BindInterface) != "" && strings.TrimSpace(*patch.Detour) != "" {
			return nil, fmt.Errorf("%w: нельзя одновременно указать исходящий интерфейс и каскадный туннель (detour)", ErrInvalidInput)
		}
	}
	if patch.Detour != nil && strings.TrimSpace(*patch.Detour) != "" && patch.BindInterface == nil {
		empty := ""
		patch.BindInterface = &empty
	}
	if patch.BindInterface != nil && strings.TrimSpace(*patch.BindInterface) != "" && patch.Detour == nil {
		empty := ""
		patch.Detour = &empty
	}
	effSubs := current.UseSubscriptionIDs
	if patch.UseSubscriptionIDs != nil {
		effSubs = *patch.UseSubscriptionIDs
	}
	effBind := current.BindInterface
	if patch.BindInterface != nil {
		b := strings.TrimSpace(*patch.BindInterface)
		patch.BindInterface = &b
		effBind = b
	}
	effDetour := current.Detour
	if patch.Detour != nil {
		d := strings.TrimSpace(*patch.Detour)
		patch.Detour = &d
		effDetour = d
	}
	if patch.BindInterface != nil || patch.Detour != nil || patch.UseSubscriptionIDs != nil {
		if err := s.validateGroupEgress(ctx, current.Tag, effSubs, effBind, effDetour); err != nil {
			return nil, err
		}
	}

	rollbackPatch := GroupUpdatePatch{
		Label:              &current.Label,
		Mode:               &current.Mode,
		URLTest:            current.URLTest,
		UseSubscriptionIDs: &current.UseSubscriptionIDs,
		DirectFirst:        &current.DirectFirst,
		FilterInclude:      &current.FilterInclude,
		FilterExclude:      &current.FilterExclude,
		BindInterface:      &current.BindInterface,
		Detour:             &current.Detour,
		Enabled:            &current.Enabled,
	}

	// Label ProxyN группы — его description на роутере: в store он пишется
	// только после того, как роутер его принял (F577, как у подписки).
	var proxyLabel *string
	if patch.Label != nil && s.proxyEnabled() && current.ProxyIndex >= 0 {
		proxyLabel, patch.Label = patch.Label, nil
	}
	g, err := s.groups.Update(id, patch)
	if err != nil {
		return nil, err
	}
	if tags, tErr := s.resolveGroupTags(*g, nil); tErr == nil {
		if cErr := s.checkGroupGraphCycle(*g, tags); cErr != nil {
			_, _ = s.groups.Update(id, rollbackPatch)
			return nil, fmt.Errorf("%w: %v", ErrInvalidInput, cErr)
		}
	}
	// Stage (пересборка групп) + Reload — одна txMu-секция (общий батч).
	if err := s.withTx(func() error { return s.reloadWithGroups(ctx) }); err != nil {
		_, _ = s.groups.Update(id, rollbackPatch)
		return g, fmt.Errorf("subscription group: reload: %w", err)
	}
	if proxyLabel != nil {
		// EnsureProxy обновляет описание ProxyN «на месте»; отказ — Label в
		// store прежний, слот чужой — переименовывать на роутере нечего.
		err := s.mutator.EnsureProxy(ctx, g.ProxyIndex, int(g.ListenPort), *proxyLabel, current.Label)
		if errors.Is(err, singbox.ErrProxyForeign) {
			s.logWarn("subscription-group-update", id, "proxy description not synced: "+err.Error())
		} else if err != nil {
			return g, fmt.Errorf("subscription group: sync proxy description: %w", err)
		}
		if g, err = s.groups.Update(id, GroupUpdatePatch{Label: proxyLabel}); err != nil {
			return nil, err
		}
	}
	s.logInfo("subscription-group-update", id, "updated")
	return g, nil
}

// DeleteGroup сносит группу целиком: outbound, route-правило, inbound,
// NDMS ProxyN и строку в store. Teardown в слоте коммитится (Reload) ДО
// снятия прокси и удаления строки — при упавшем reload строка остаётся и
// retry возможен (зеркалит deleteLocked подписок); иначе agg-* сущности
// зависли бы в конфиге без владельца, а повторный вызов получал бы 404.
func (s *Service) DeleteGroup(ctx context.Context, id string) error {
	if s.groups == nil {
		return ErrGroupsDisabled
	}
	s.groupMu.Lock()
	defer s.groupMu.Unlock()

	g, err := s.groups.Get(id)
	if err != nil {
		return err
	}
	// Teardown-мутации + Reload — одна txMu-секция (общий батч адаптера).
	if err := s.withTx(func() error {
		s.mutator.RemoveRouteRule(g.InboundTag, g.Tag)
		s.mutator.RemoveInbound(g.InboundTag)
		s.mutator.RemoveOutbound(g.Tag)
		// Строка группы ещё в store — исключаем её из пересборки, чтобы
		// stageGroups не вернул снятые сущности в этот же батч.
		s.stageGroupsExcept(nil, id)
		return s.mutator.Reload(ctx)
	}); err != nil {
		return fmt.Errorf("subscription group: delete reload: %w", err)
	}
	// Ошибка снятия прокси не блокирует удаление строки (симметрично
	// Service.Delete для подписок): осиротевший ProxyN подберёт cleanup-свип.
	if g.ProxyIndex >= 0 {
		if err := s.mutator.RemoveProxy(ctx, g.ProxyIndex, g.Label); err != nil {
			s.logWarn("subscription-group-delete", id, "remove proxy failed: "+err.Error())
		}
	}
	if err := s.groups.Delete(id); err != nil {
		return err
	}
	s.logInfo("subscription-group-delete", id, "deleted")
	return nil
}
