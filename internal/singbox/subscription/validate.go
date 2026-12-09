package subscription

import (
	"fmt"
	"maps"
	"regexp"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// DropReason records one outbound that was filtered out of a subscription,
// for surfacing back to the user (UI / app log) so they understand which
// servers were skipped and why.
type DropReason struct {
	Tag    string `json:"tag"`
	Reason string `json:"reason"`
}

// preFilterOutbounds runs the in-Go Pass 1 of the subscription validation
// pipeline (issue #221). Drops outbounds that violate structural rules
// we are confident will not move in upstream sing-box (UUID format,
// reality-requires-uTLS, required field presence). Group outbounds
// (selector / urltest) are NOT filtered here — that happens during
// reference cleanup after a leaf outbound is removed.
//
// singboxFeatures is the list of build tags from the installed sing-box
// binary (Features field of InstallStatus). When non-empty, outbounds
// that require an optional tag (e.g. naive needs
// with_naive_outbound) are dropped early with a user-facing reason
// instead of waiting for `sing-box check` to report "unknown outbound
// type".
//
// Returns the kept outbounds (same shape) and the list of dropped ones
// with a human-readable reason. Outbounds whose shape we cannot parse
// (non-object) are dropped with reason "non-object outbound" — sing-box
// would reject the whole config on those anyway.
func preFilterOutbounds(outbounds []any, singboxFeatures []string) ([]any, []DropReason) {
	kept := make([]any, 0, len(outbounds))
	dropped := []DropReason{}
	for _, raw := range outbounds {
		ob, ok := raw.(map[string]any)
		if !ok {
			dropped = append(dropped, DropReason{Tag: "", Reason: "non-object outbound"})
			continue
		}
		if reason := classifyOutbound(ob); reason != "" {
			dropped = append(dropped, DropReason{Tag: outboundTag(ob), Reason: reason})
			continue
		}
		if len(singboxFeatures) > 0 {
			if reason := classifyOutboundFeatureSupport(ob, singboxFeatures); reason != "" {
				dropped = append(dropped, DropReason{Tag: outboundTag(ob), Reason: reason})
				continue
			}
		}
		kept = append(kept, ob)
	}
	return kept, dropped
}

func isGroupOutbound(typ string) bool {
	return typ == "selector" || typ == "urltest" || typ == "fallback"
}

// classifyOutbound returns "" when the outbound passes Pass 1 rules,
// or a short human-readable reason string when it should be dropped.
func classifyOutbound(ob map[string]any) string {
	typ, _ := ob["type"].(string)
	if typ == "" {
		return "missing type"
	}
	// Group outbounds: validated after leaf cleanup; skip here.
	if isGroupOutbound(typ) {
		return ""
	}
	// Аутбаунд hysteria2 с реле адреса не имеет по построению: sing-box берёт
	// его из realm.server_url и прямо запрещает соседство с server/server_port
	// (protocol/hysteria2/outbound.go). Общее требование «есть server» такой
	// узел отбрасывало бы с причиной «missing server».
	viaRealm := false
	if typ == "hysteria2" {
		if realm, _ := ob["realm"].(map[string]any); realm != nil {
			// Признак засчитывается только у пригодного блока: пустой realm
			// и realm рядом с адресом движок отвергает сам
			// (protocol/hysteria2/outbound.go), и пропускать такое в конфиг
			// незачем — отказ с внятной причиной честнее.
			url, _ := realm["server_url"].(string)
			_, hasServer := ob["server"]
			_, hasPort := ob["server_port"]
			_, hasPorts := ob["server_ports"]
			if url == "" {
				return "realm without server_url"
			}
			if hasServer || hasPort || hasPorts {
				return "realm conflicts with server/server_port/server_ports"
			}
			viaRealm = true
		}
	}

	// Universal required fields for connect-style outbounds.
	srv, ok := ob["server"].(string)
	if !ok || srv == "" {
		// Direct/block/dns don't take a server — exempt those.
		switch typ {
		case "direct", "block", "dns":
			// ok
		default:
			if !viaRealm {
				return "missing server"
			}
		}
	}
	// mieru и hysteria2 принимают вместо server_port диапазоны server_ports:
	// sing-box требует хотя бы одно из двух (protocol/mieru/outbound.go),
	// и vlink строит mieru из Clash port-range без server_port (F740).
	ranges, _ := ob["server_ports"].([]any)
	viaRanges := (typ == "mieru" || typ == "hysteria2") && len(ranges) > 0
	port := portValue(ob["server_port"])
	if port < 1 || port > 65535 {
		switch typ {
		case "direct", "block", "dns":
			// ok
		default:
			if !viaRealm && !viaRanges {
				return "missing or invalid server_port"
			}
		}
	}
	// Type-specific rules.
	switch typ {
	case "vless", "vmess":
		if !isValidUUID(stringOf(ob["uuid"])) {
			return "invalid uuid format"
		}
		if reason := checkRealityUTLS(ob); reason != "" {
			return reason
		}
	case "trojan":
		// trojan uses password, not uuid; reality+utls coupling still applies.
		if reason := checkRealityUTLS(ob); reason != "" {
			return reason
		}
	case "hysteria2":
		if stringOf(ob["password"]) == "" {
			return "missing hysteria2 password"
		}
	case "shadowsocks":
		if stringOf(ob["password"]) == "" {
			return "missing shadowsocks password"
		}
		if stringOf(ob["method"]) == "" {
			return "missing shadowsocks method"
		}
	}

	if srv != "" {
		lowerSrv := strings.ToLower(strings.TrimSpace(srv))
		if lowerSrv == "0.0.0.0" || (port == 1 && (lowerSrv == "127.0.0.1" || lowerSrv == "localhost" || lowerSrv == "::1")) {
			switch typ {
			case "direct", "block", "dns":
				// ok
			default:
				return "non-routable/dummy host"
			}
		}
	}
	return ""
}

// classifyOutboundFeatureSupport returns "" when the outbound's required
// build tag (if any) is present in singboxFeatures. Otherwise returns a
// short human-readable reason string like
// `naive: missing sing-box build tag "with_naive_outbound",
// update sing-box to a version supporting naive` (singbox.MissingBuildTagMsg).
func classifyOutboundFeatureSupport(ob map[string]any, singboxFeatures []string) string {
	typ, _ := ob["type"].(string)
	if typ == "" || isGroupOutbound(typ) {
		return ""
	}
	required := singbox.OutboundTypeRequiresFeature(typ)
	if required == "" {
		return ""
	}
	if singbox.OutboundSupportedByFeatures(singboxFeatures, typ) {
		return ""
	}
	return typ + ": " + singbox.MissingBuildTagMsg(required, typ)
}

// checkRealityUTLS reports the "reality requires uTLS" structural rule
// that caused issue #221. Reality (TLS escape protocol) on the client
// side ONLY works when uTLS fingerprinting is also enabled — sing-box
// rejects the outbound with FATAL "uTLS is required by reality client"
// at process init, killing the whole config.
func checkRealityUTLS(ob map[string]any) string {
	tls, _ := ob["tls"].(map[string]any)
	if tls == nil {
		return ""
	}
	reality, _ := tls["reality"].(map[string]any)
	if reality == nil {
		return ""
	}
	enabled, _ := reality["enabled"].(bool)
	if !enabled {
		return ""
	}
	utls, _ := tls["utls"].(map[string]any)
	if utls == nil {
		return "reality requires utls block"
	}
	utlsEnabled, _ := utls["enabled"].(bool)
	if !utlsEnabled {
		return "reality requires utls.enabled=true"
	}
	return ""
}

// outboundTag extracts the "tag" field from an outbound map. Empty
// string when missing — caller decides how to surface that.
func outboundTag(ob map[string]any) string {
	return stringOf(ob["tag"])
}

// stringOf returns v as string when it is one, otherwise "".
func stringOf(v any) string {
	s, _ := v.(string)
	return s
}

// portValue coerces a JSON-decoded port value (float64 by default) to int.
// Returns 0 when not numeric.
func portValue(v any) int {
	switch n := v.(type) {
	case float64:
		return int(n)
	case int:
		return n
	case int64:
		return int(n)
	}
	return 0
}

// uuidRe matches the canonical RFC-4122 UUID textual form: 8-4-4-4-12
// hex digits. Sing-box accepts only this form for vless/vmess uuid.
var uuidRe = regexp.MustCompile(`^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$`)

func isValidUUID(s string) bool {
	return uuidRe.MatchString(s)
}

// subscriptionsOutboundIndex returns the local index of the outbound a
// sing-box check failure was attributed to, when it belongs to our slot.
// Attribution happens in orchestrator.CheckMerged — only it knows the
// snapshot composition (sing-box reports initialize errors with an index
// into the MERGED outbounds array). An error attributed to another slot's
// outbound — or not attributed at all — returns false: we cannot
// self-heal by dropping one of ours.
func subscriptionsOutboundIndex(res orchestrator.ValidationResult) (int, bool) {
	for _, e := range res.Errors {
		if e.OutboundIndex != nil && e.OutboundSlot == orchestrator.SlotSubscriptions {
			return *e.OutboundIndex, true
		}
	}
	return -1, false
}

// rejectedGroupErr — ошибка вместо дропа, когда движок отверг групповой
// outbound. Группы в слоте собираем только мы (BuildGroupOutbound,
// BuildAggregateGroupOutbound; группы из sing-box JSON vlink отбрасывает
// при разборе), так что это не мусор подписки: выбросить её значит молча
// снять маршрутизацию на подписку, а UI показывал бы режим включённым
// (F714). Типичный случай — fallback на sing-box старше пина.
func rejectedGroupErr(cfg *slotConfig, idx int, reason string) error {
	if idx < 0 || idx >= len(cfg.Outbounds) {
		return nil
	}
	ob, _ := cfg.Outbounds[idx].(map[string]any)
	typ, _ := ob["type"].(string)
	if !isGroupOutbound(typ) {
		return nil
	}
	if strings.Contains(reason, "unknown outbound type") {
		return fmt.Errorf("%w: установленный sing-box не поддерживает группы типа %q — обновите sing-box", ErrValidation, typ)
	}
	return fmt.Errorf("%w: sing-box отверг группу %q: %s", ErrValidation, outboundTag(ob), reason)
}

// dropOutboundAndCleanRefs removes the outbound at index `idx` from cfg
// and cascades the cleanup: any selector / urltest / route rule that
// referenced its tag is updated (tag removed from outbound lists,
// rules dropped, selector.default re-pointed if it became dangling,
// empty groups removed). Mutates cfg in place; returns the dropped tag
// for caller's bookkeeping.
func dropOutboundAndCleanRefs(cfg *slotConfig, idx int) (string, error) {
	if idx < 0 || idx >= len(cfg.Outbounds) {
		return "", fmt.Errorf("dropOutboundAndCleanRefs: idx %d out of range [0,%d)", idx, len(cfg.Outbounds))
	}
	ob, _ := cfg.Outbounds[idx].(map[string]any)
	tag := outboundTag(ob)
	cfg.Outbounds = append(cfg.Outbounds[:idx], cfg.Outbounds[idx+1:]...)
	if tag == "" {
		// No tag to cascade; nothing else references it by name.
		return "", nil
	}
	cleanReferencesToTag(cfg, tag)
	return tag, nil
}

// cleanReferencesToTag walks outbounds (selectors / urltests) and route
// rules, removing every reference to the dropped tag. Group outbounds
// that lose all members are themselves dropped (recursively cascading).
func cleanReferencesToTag(cfg *slotConfig, tag string) {
	// Iterate by index because we may mutate the slice (drop empty groups).
	for i := 0; i < len(cfg.Outbounds); {
		ob, ok := cfg.Outbounds[i].(map[string]any)
		if !ok {
			i++
			continue
		}
		typ, _ := ob["type"].(string)
		if !isGroupOutbound(typ) {
			i++
			continue
		}
		raw, _ := ob["outbounds"].([]any)
		filtered := raw[:0:0]
		for _, t := range raw {
			if stringOf(t) != tag {
				filtered = append(filtered, t)
			}
		}
		def, _ := ob["default"].(string)
		if len(filtered) == len(raw) && def != tag {
			i++
			continue
		}
		// Правка — на копии карты: снимок пакета (slotSnapshot) неглубокий,
		// и урезанная по месту карта пережила бы откат неудачного flush —
		// следующая запись (или PersistSelectorDefault) унесла бы её на диск
		// мимо проверки (F653).
		ob = maps.Clone(ob)
		cfg.Outbounds[i] = ob
		ob["outbounds"] = filtered
		// selector.default may point at the dropped tag; re-aim or drop selector.
		if def == tag {
			if len(filtered) > 0 {
				ob["default"] = stringOf(filtered[0])
			} else {
				delete(ob, "default")
			}
		}
		// Empty group → drop the group itself (also recursive).
		if len(filtered) == 0 {
			groupTag := outboundTag(ob)
			cfg.Outbounds = append(cfg.Outbounds[:i], cfg.Outbounds[i+1:]...)
			if groupTag != "" && groupTag != tag {
				cleanReferencesToTag(cfg, groupTag)
			}
			continue
		}
		i++
	}

	// Route rules referencing dropped tag.
	if cfg.Route != nil {
		if rawRules, ok := cfg.Route["rules"].([]any); ok {
			filtered := rawRules[:0:0]
			for _, raw := range rawRules {
				rule, ok := raw.(map[string]any)
				if !ok {
					filtered = append(filtered, raw)
					continue
				}
				if outb, _ := rule["outbound"].(string); outb == tag {
					continue
				}
				filtered = append(filtered, rule)
			}
			cfg.Route["rules"] = filtered
		}
		if final, _ := cfg.Route["final"].(string); final == tag {
			delete(cfg.Route, "final")
		}
	}
}

// formatDropList returns a compact "tag (reason); tag (reason); ..."
// string for app-log lines. Empty input returns "".
func formatDropList(drops []DropReason) string {
	if len(drops) == 0 {
		return ""
	}
	parts := make([]string, 0, len(drops))
	for _, d := range drops {
		tag := d.Tag
		if tag == "" {
			tag = "<no-tag>"
		}
		parts = append(parts, fmt.Sprintf("%s (%s)", tag, d.Reason))
	}
	return strings.Join(parts, "; ")
}

// stripUnsupportedGroupFields убирает из групп urltest/fallback поля, которых
// не знает установленный бинарь (решение 10: проверка при материализации, а
// не только при сохранении — бинарь могли откатить, автоустановка выключена;
// бинарь 50 на `bandwidth_test` падает FATAL `unknown field`). Группа
// остаётся, теряется лишь проверка скорости. Карты не правятся на месте:
// slotSnapshot — мелкая копия. has зовётся, только если есть что вырезать
// (на старте первая проба может хэшировать бинарь). changed=false — вход
// возвращён как есть.
func stripUnsupportedGroupFields(outbounds []any, has func(string) bool) (out []any, changed bool) {
	for i, ob := range outbounds {
		m, ok := ob.(map[string]any)
		if !ok || (m["type"] != "urltest" && m["type"] != "fallback") {
			continue
		}
		if _, ok := m["bandwidth_test"]; !ok {
			continue
		}
		if out == nil {
			if has(singbox.CapBandwidthTest) {
				return outbounds, false
			}
			out = slices.Clone(outbounds)
		}
		c := maps.Clone(m)
		delete(c, "bandwidth_test")
		out[i] = c
	}
	if out == nil {
		return outbounds, false
	}
	return out, true
}
