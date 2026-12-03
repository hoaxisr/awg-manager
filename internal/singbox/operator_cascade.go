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
	return fmt.Sprintf("целевой выход %q сейчас недоступен (туннель остановлен) — трафик заблокирован до запуска", target)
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
// outbound-тега для fail-closed деградации в "block" при остановке AWG.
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
	target = strings.TrimSpace(target)
	if target == "" || target == "direct" || target == "block" || target == "dns" {
		return true
	}
	o.targetRenameMu.Lock()
	fn := o.cascadeAvailability
	o.targetRenameMu.Unlock()
	if fn != nil {
		return fn(ctx, target)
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

func (o *Operator) validateTunnelEgress(ctx context.Context, tag string, outbound json.RawMessage) (string, error) {
	var obMap map[string]any
	if err := json.Unmarshal(outbound, &obMap); err != nil {
		return "", fmt.Errorf("bad outbound json: %w", err)
	}
	bindIface := strings.TrimSpace(strOr(obMap["bind_interface"], ""))
	detour := strings.TrimSpace(strOr(obMap["detour"], ""))
	if bindIface != "" && detour != "" {
		return "", fmt.Errorf("%w: bind_interface и detour нельзя задавать одновременно", ErrInvalidTunnelEgress)
	}
	if detour == "" {
		return "", nil
	}
	if detour == tag {
		return "", fmt.Errorf("%w: туннель %q не может ссылаться сам на себя через detour", ErrInvalidTunnelEgress, tag)
	}
	if detour == "block" {
		return "", nil
	}
	if v := o.getCascadeValidator(); v != nil {
		if err := v(ctx, tag, detour); err != nil {
			return "", fmt.Errorf("%w: %v", ErrInvalidTunnelEgress, err)
		}
	}
	return detour, nil
}

// applyCascadeMaterialization перед записью 10-tunnels.json подставляет в
// каждый user outbound эффективный detour (живой тег или "block" при остановке
// целевого внешнего туннеля).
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
			continue
		}
		if o.isCascadeOutboundAvailable(ctx, desired) {
			ob["detour"] = desired
		} else {
			ob["detour"] = "block"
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

// ReconcileCascadeDetours синхронизирует материализованный detour (живой тег ↔
// "block") в 10-tunnels.json после запуска или остановки целевых туннелей.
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
		desired := cs.get(tag)
		if desired == "" && cur != "" && cur != "block" && !o.isCascadeOutboundAvailable(ctx, cur) {
			_ = cs.set(tag, cur)
			desired = cur
		}
		if desired == "" {
			continue
		}
		want := desired
		if !o.isCascadeOutboundAvailable(ctx, desired) {
			want = "block"
		}
		if cur != want {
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
