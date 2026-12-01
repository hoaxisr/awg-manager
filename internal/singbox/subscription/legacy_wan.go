package subscription

import (
	"context"
	"strings"
)

// legacyWANDNSPrefix — теги DNS-записей, которые ставил удалённый Multi-WAN.
const legacyWANDNSPrefix = "awgm-uplink-dns-"

// ReleaseLegacyWAN возвращает подписку на системный маршрут: снимает привязку
// к WAN, которую ставил удалённый Multi-WAN, у неё и у всех её членов.
func (s *Service) ReleaseLegacyWAN(ctx context.Context, id string) error {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	empty := ""
	sub, err := s.store.Update(id, UpdatePatch{BindInterface: &empty})
	if err != nil {
		return err
	}
	return s.rematerializeMembersBind(ctx, sub, true, false, true)
}

// stripLegacyWANDialFields снимает с члена адреса источника и резолвер, которые
// ставил Multi-WAN; bind_interface снимает materializeMemberOutbound.
func stripLegacyWANDialFields(ob map[string]any) map[string]any {
	out := make(map[string]any, len(ob))
	for k, v := range ob {
		out[k] = v
	}
	if r, ok := out["domain_resolver"].(map[string]any); ok {
		if s, _ := r["server"].(string); strings.HasPrefix(s, legacyWANDNSPrefix) {
			delete(out, "domain_resolver")
		}
	}
	delete(out, "inet4_bind_address")
	delete(out, "inet6_bind_address")
	return out
}

// stripLegacyWANDNS убирает из слота подписок DNS-записи Multi-WAN, на которые
// больше не ссылается ни один outbound: ссылки снимает stripLegacyWANDialFields
// при пересборке членов, а запись со ссылкой оставлять обязательно.
func stripLegacyWANDNS(dns map[string]any, outbounds []any) {
	servers, ok := dns["servers"].([]any)
	if !ok {
		return
	}
	used := map[string]bool{}
	for _, v := range outbounds {
		if ob, ok := v.(map[string]any); ok {
			if r, ok := ob["domain_resolver"].(map[string]any); ok {
				if s, _ := r["server"].(string); s != "" {
					used[s] = true
				}
			}
		}
	}
	kept := servers[:0:0]
	for _, v := range servers {
		if s, ok := v.(map[string]any); ok {
			if tag, _ := s["tag"].(string); strings.HasPrefix(tag, legacyWANDNSPrefix) && !used[tag] {
				continue
			}
		}
		kept = append(kept, v)
	}
	if len(kept) != len(servers) {
		dns["servers"] = kept
	}
}
