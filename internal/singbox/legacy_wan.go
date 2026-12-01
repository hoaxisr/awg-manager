package singbox

import (
	"context"
	"errors"
	"os"
	"strings"
)

// legacyWANDNSPrefix — теги DNS-записей, которые ставил удалённый Multi-WAN.
const legacyWANDNSPrefix = "awgm-uplink-dns-"

// ReleaseLegacyWAN возвращает outbound тегов tags на системный маршрут: снимает
// привязку к WAN, которую ставил удалённый Multi-WAN, и его DNS-записи. Записи
// снимаются у всех outbound, иначе останутся ссылки на удалённый резолвер.
func (o *Operator) ReleaseLegacyWAN(ctx context.Context, tags []string) error {
	o.migrationMu.Lock()
	defer o.migrationMu.Unlock()
	cfg, err := o.loadConfig()
	if errors.Is(err, os.ErrNotExist) {
		return nil // туннелей sing-box нет: снимать нечего
	}
	if err != nil {
		return err
	}
	want := make(map[string]bool, len(tags))
	for _, t := range tags {
		want[t] = true
	}
	if !stripLegacyWAN(cfg.raw, want) {
		return nil
	}
	return o.ApplyConfig(ctx, cfg)
}

func stripLegacyWAN(raw map[string]any, tags map[string]bool) bool {
	changed := false
	obs, _ := raw["outbounds"].([]any)
	for _, v := range obs {
		ob, ok := v.(map[string]any)
		if !ok {
			continue
		}
		if r, ok := ob["domain_resolver"].(map[string]any); ok {
			if s, _ := r["server"].(string); strings.HasPrefix(s, legacyWANDNSPrefix) {
				delete(ob, "domain_resolver")
				changed = true
			}
		}
		tag, _ := ob["tag"].(string)
		if !tags[tag] {
			continue
		}
		// bind_interface — выбор выхода (via), его оставляем. Адреса — снимок адреса
		// WAN, который обновлял Multi-WAN: после смены адреса выход бы сломался.
		for _, k := range []string{"inet4_bind_address", "inet6_bind_address"} {
			if _, ok := ob[k]; ok {
				delete(ob, k)
				changed = true
			}
		}
	}
	dns, _ := raw["dns"].(map[string]any)
	servers, _ := dns["servers"].([]any)
	kept := servers[:0:0]
	for _, v := range servers {
		if s, ok := v.(map[string]any); ok {
			if tag, _ := s["tag"].(string); strings.HasPrefix(tag, legacyWANDNSPrefix) {
				changed = true
				continue
			}
		}
		kept = append(kept, v)
	}
	if len(kept) != len(servers) {
		dns["servers"] = kept
	}
	return changed
}
