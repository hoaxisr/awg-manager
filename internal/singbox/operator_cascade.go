package singbox

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"slices"
	"strings"
)

func cascadeDegradedReason(target string) string {
	return fmt.Sprintf("целевой выход %q сейчас недоступен (туннель остановлен) — входящий трафик заблокирован (reject) до запуска", target)
}

func (o *Operator) cascades() *cascadeStore {
	o.targetRenameMu.Lock()
	defer o.targetRenameMu.Unlock()
	if o.cascadeStore == nil {
		o.cascadeStore = openCascadeStore(o.dir)
	}
	return o.cascadeStore
}

// SetCascadeValidator задаёт проверку целевого outbound-тега и ацикличности
// при сохранении detour на одиночном туннеле (10-tunnels.json).
func (o *Operator) SetCascadeValidator(fn func(ctx context.Context, tag, detour string) error) {
	o.targetRenameMu.Lock()
	o.cascadeValidator = fn
	o.targetRenameMu.Unlock()
}

// SetCascadeAvailability задаёт проверку доступности внешнего целевого
// outbound-тега для fail-closed деградации (action: "reject" на входе)
// при остановке целевого туннеля.
func (o *Operator) SetCascadeAvailability(fn func(ctx context.Context, tag string) bool) {
	o.targetRenameMu.Lock()
	o.cascadeAvailability = fn
	o.targetRenameMu.Unlock()
}

func (o *Operator) getCascadeValidator() func(ctx context.Context, tag, detour string) error {
	o.targetRenameMu.Lock()
	fn := o.cascadeValidator
	o.targetRenameMu.Unlock()
	return fn
}

func (o *Operator) isCascadeOutboundAvailable(ctx context.Context, target string) bool {
	return o.isCascadeOutboundAvailableVisited(ctx, target, map[string]bool{})
}

func (o *Operator) isCascadeOutboundAvailableVisited(ctx context.Context, target string, visited map[string]bool) bool {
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
	o.targetRenameMu.Lock()
	fn := o.cascadeAvailability
	o.targetRenameMu.Unlock()
	if fn != nil && !fn(ctx, target) {
		return false
	}
	if upstream := o.cascades().get(target); upstream != "" && upstream != target {
		return o.isCascadeOutboundAvailableVisited(ctx, upstream, visited)
	}
	return true
}

func (o *Operator) enrichTunnelCascade(ctx context.Context, t *TunnelInfo) {
	if t == nil {
		return
	}
	if desired := o.cascades().get(t.Tag); desired != "" {
		t.Detour = desired
	}
	if t.Detour == "" || t.Detour == "block" || t.Detour == "direct" || t.Detour == "dns" {
		return
	}
	if !o.isCascadeOutboundAvailable(ctx, t.Detour) {
		t.CascadeDegraded = true
		t.CascadeDegradedReason = cascadeDegradedReason(t.Detour)
	}
}

func (o *Operator) unmarshalTunnelForEdit(tag string, raw json.RawMessage) json.RawMessage {
	desired := o.cascades().get(tag)
	if desired == "" {
		return raw
	}
	var obMap map[string]any
	if err := json.Unmarshal(raw, &obMap); err != nil {
		return raw
	}
	if cur, _ := obMap["detour"].(string); cur != "block" && cur != "" {
		return raw
	}
	obMap["detour"] = desired
	patched, err := json.Marshal(obMap)
	if err != nil {
		return raw
	}
	return patched
}

func stripDialBindFields(ob map[string]any) {
	delete(ob, "bind_interface")
	delete(ob, "inet4_bind_address")
	delete(ob, "inet6_bind_address")
	delete(ob, "routing_mark")
}

func hasDialBindFields(ob map[string]any) bool {
	if strings.TrimSpace(strOr(ob["bind_interface"], "")) != "" ||
		strings.TrimSpace(strOr(ob["inet4_bind_address"], "")) != "" ||
		strings.TrimSpace(strOr(ob["inet6_bind_address"], "")) != "" {
		return true
	}
	if rm, ok := toInt(ob["routing_mark"]); ok && rm != 0 {
		return true
	}
	return false
}

func (o *Operator) validateTunnelEgress(ctx context.Context, tag string, outbound json.RawMessage) (string, error) {
	var obMap map[string]any
	if err := json.Unmarshal(outbound, &obMap); err != nil {
		return "", fmt.Errorf("bad outbound json: %w", err)
	}
	detour := strings.TrimSpace(strOr(obMap["detour"], ""))
	if hasDialBindFields(obMap) && detour != "" {
		return "", fmt.Errorf("%w: bind_interface / address / routing_mark и detour нельзя задавать одновременно", ErrInvalidTunnelEgress)
	}
	if detour == "" {
		return "", nil
	}
	if detour == tag {
		return "", fmt.Errorf("%w: туннель %q не может ссылаться сам на себя через detour", ErrInvalidTunnelEgress, tag)
	}
	if detour == "block" {
		return "", fmt.Errorf("%w: outbound %q удалён в sing-box 1.14+", ErrInvalidTunnelEgress, detour)
	}
	if v := o.getCascadeValidator(); v != nil {
		if err := v(ctx, tag, detour); err != nil {
			return "", fmt.Errorf("%w: %v", ErrInvalidTunnelEgress, err)
		}
	}
	return detour, nil
}

func setDocTunnelRouteReject(doc map[string]any, tag string, reject bool) {
	if doc == nil || tag == "" {
		return
	}
	inTag := tag + "-in"
	route, _ := doc["route"].(map[string]any)
	if route == nil {
		route = map[string]any{"rules": []any{}}
		doc["route"] = route
	}
	rules, _ := route["rules"].([]any)
	updated := false
	for i, v := range rules {
		r, ok := v.(map[string]any)
		if !ok || !ruleMatchesInbound(r, inTag) {
			continue
		}
		if reject {
			rules[i] = map[string]any{
				"inbound": inTag,
				"action":  "reject",
			}
		} else {
			rules[i] = map[string]any{
				"inbound":  inTag,
				"outbound": tag,
			}
		}
		updated = true
		break
	}
	if !updated {
		var entry map[string]any
		if reject {
			entry = map[string]any{"inbound": inTag, "action": "reject"}
		} else {
			entry = map[string]any{"inbound": inTag, "outbound": tag}
		}
		rules = append([]any{entry}, rules...)
	}
	route["rules"] = rules
}

// applyCascadeMaterialization перед записью 10-tunnels.json подставляет в
// каждый user outbound живой detour, а при недоступности целевого туннеля
// снимает detour и переводит локальное правило inbound'а на action: "reject"
// (без несуществующего outbound'а "block").
func (o *Operator) applyCascadeMaterialization(ctx context.Context, doc map[string]any) {
	if doc == nil {
		return
	}
	rawObs, _ := doc["outbounds"].([]any)
	if len(rawObs) == 0 {
		return
	}
	cs := o.cascades()
	for _, raw := range rawObs {
		ob, ok := raw.(map[string]any)
		if !ok {
			continue
		}
		tag := strings.TrimSpace(strOr(ob["tag"], ""))
		if tag == "" || isDeviceProxyOutboundTag(tag) {
			continue
		}
		// Если bind_interface уже задан (включая managed uplink), detour не ставим.
		if strings.TrimSpace(strOr(ob["bind_interface"], "")) != "" {
			continue
		}
		desired := cs.get(tag)
		if desired == "" {
			cur := strings.TrimSpace(strOr(ob["detour"], ""))
			if cur != "" && cur != "block" && !o.isCascadeOutboundAvailable(ctx, cur) {
				_ = cs.set(tag, cur)
				desired = cur
			}
		}
		if desired == "" {
			if cur := strings.TrimSpace(strOr(ob["detour"], "")); cur == "block" {
				delete(ob, "detour")
			}
			continue
		}
		if o.isCascadeOutboundAvailable(ctx, desired) {
			stripDialBindFields(ob)
			ob["detour"] = desired
			setDocTunnelRouteReject(doc, tag, false)
		} else {
			delete(ob, "detour")
			setDocTunnelRouteReject(doc, tag, true)
		}
	}
}

// TunnelsReferencing возвращает теги одиночных туннелей из 10-tunnels.json,
// чей желаемый или фактический detour указывает на targetTag.
func (o *Operator) TunnelsReferencing(targetTag string) []string {
	targetTag = strings.TrimSpace(targetTag)
	if targetTag == "" {
		return nil
	}
	seen := map[string]bool{}
	for _, t := range o.cascades().referencing(targetTag) {
		seen[t] = true
	}
	if cfg, err := o.loadConfig(); err == nil {
		for _, ob := range cfg.userOutbounds() {
			t := strings.TrimSpace(strOr(ob["tag"], ""))
			d := strings.TrimSpace(strOr(ob["detour"], ""))
			if t != "" && t != targetTag && d == targetTag {
				seen[t] = true
			}
		}
	}
	if len(seen) == 0 {
		return nil
	}
	out := make([]string, 0, len(seen))
	for t := range seen {
		out = append(out, t)
	}
	slices.Sort(out)
	return out
}

// DesiredDetourOverrides возвращает карту желаемых каскадных рёбер
// (tunnelTag -> []string{targetTag}) для проверок ацикличности в оркестраторе.
func (o *Operator) DesiredDetourOverrides() map[string][]string {
	out := map[string][]string{}
	if cfg, err := o.loadConfig(); err == nil {
		for _, ob := range cfg.userOutbounds() {
			t := strings.TrimSpace(strOr(ob["tag"], ""))
			d := strings.TrimSpace(strOr(ob["detour"], ""))
			if t != "" && d != "" && d != "block" {
				out[t] = []string{d}
			}
		}
	}
	for k, v := range o.cascades().all() {
		if k != "" && v != "" && v != "block" {
			out[k] = []string{v}
		}
	}
	if len(out) == 0 {
		return nil
	}
	return out
}

// ReconcileCascadeDetours синхронизирует материализованный detour и правило
// inbound (action: "reject" ↔ outbound) в 10-tunnels.json после запуска или
// остановки целевых туннелей.
func (o *Operator) ReconcileCascadeDetours(ctx context.Context) error {
	o.migrationMu.Lock()
	defer o.migrationMu.Unlock()

	cfg, err := o.loadConfig()
	if err != nil {
		if os.IsNotExist(err) {
			return nil
		}
		return err
	}
	cs := o.cascades()
	needsRewrite := false
	for _, ob := range cfg.userOutbounds() {
		tag := strings.TrimSpace(strOr(ob["tag"], ""))
		if tag == "" {
			continue
		}
		cur := strings.TrimSpace(strOr(ob["detour"], ""))
		if cur == "block" {
			needsRewrite = true
			break
		}
		desired := cs.get(tag)
		if desired == "" && cur != "" && !o.isCascadeOutboundAvailable(ctx, cur) {
			_ = cs.set(tag, cur)
			desired = cur
		}
		if desired == "" {
			if cfg.IsTunnelCascadeRejected(tag) {
				needsRewrite = true
				break
			}
			continue
		}
		avail := o.isCascadeOutboundAvailable(ctx, desired)
		wantDetour := desired
		if !avail {
			wantDetour = ""
		}
		if cur != wantDetour || cfg.IsTunnelCascadeRejected(tag) != !avail {
			needsRewrite = true
			break
		}
	}
	if !needsRewrite {
		return nil
	}
	return o.writeTunnelsSlot(cfg, true)
}

// ResetCascadeStore очищает желаемые каскадные привязки одиночных туннелей.
func (o *Operator) ResetCascadeStore() error {
	return o.cascades().reset()
}

// ReloadCascadeStore перечитывает tunnel-cascades.json с диска.
func (o *Operator) ReloadCascadeStore() error {
	return o.cascades().reload()
}
