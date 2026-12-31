package orchestrator

import (
	"bytes"
	"encoding/json"
	"fmt"
	"path/filepath"
	"slices"
)

// DetourUsers — теги outbound'ов и endpoint'ов вне tags, которые ходят через
// один из tags (detour), во всех копиях слотов: выключенный слот и черновик
// включатся позже со своей ссылкой. Файл, который не разобрался, а тег
// упоминает, назван по имени (как в scanReferenced — консервативно). Ошибка —
// файл не прочитан.
func (o *Orchestrator) DetourUsers(tags []string) ([]string, error) {
	type item struct {
		Tag    string `json:"tag"`
		Detour string `json:"detour"`
	}
	target := make(map[string]bool, len(tags))
	for _, t := range tags {
		target[t] = t != ""
	}
	var out []string
	for _, path := range o.slotPaths(nil) {
		data, err := readIfExists(path)
		if err != nil {
			return nil, fmt.Errorf("DetourUsers %s: %w", path, err)
		}
		if len(data) == 0 {
			continue
		}
		var cfg struct {
			Outbounds []item `json:"outbounds"`
			Endpoints []item `json:"endpoints"`
		}
		if json.Unmarshal(data, &cfg) != nil {
			if slices.ContainsFunc(tags, func(t string) bool { return bytes.Contains(data, []byte(`"`+t+`"`)) }) {
				out = append(out, filepath.Base(path))
			}
			continue
		}
		for _, it := range append(cfg.Outbounds, cfg.Endpoints...) {
			if target[it.Detour] && !target[it.Tag] {
				out = append(out, it.Tag)
			}
		}
	}
	slices.Sort(out)
	return slices.Compact(out), nil
}
