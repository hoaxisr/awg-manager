package subscription

import "maps"

// standaloneSlot — слот для проверки без остальных слотов: detour и
// domain_resolver серверов ссылаются на соседние слоты (каскад), и отдельная
// проверка отбраковала бы исправный сервер. Сами ссылки проверяет merged-цикл.
func standaloneSlot(cfg slotConfig) slotConfig {
	outbounds := make([]any, len(cfg.Outbounds))
	for i, v := range cfg.Outbounds {
		if ob, ok := v.(map[string]any); ok {
			ob = maps.Clone(ob) // тела общие с памятью адаптера
			delete(ob, "detour")
			delete(ob, "domain_resolver")
			v = ob
		}
		outbounds[i] = v
	}
	cfg.Outbounds = outbounds
	return cfg
}
