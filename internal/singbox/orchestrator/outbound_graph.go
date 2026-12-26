package orchestrator

import (
	"fmt"
	"slices"
	"sort"
	"strings"
)

// builtinOutboundTags — теги, которые sing-box объявляет неявно, без записи в
// конфиге. Начиная с 1.13 это только "direct" (box.go: outboundManager.Initialize);
// прежние special-outbound'ы "block" и "dns" неявно больше не создаются, и
// ссылка на них роняет старт ("dependency[block] not found"), хотя
// `sing-box check` её пропускает. Единый источник для validateWithEnabled и
// enabledOutboundTagsLocked: валидация и prune обязаны видеть одно и то же.
var builtinOutboundTags = map[string]bool{
	"direct": true,
}

// builtinOutboundTagSet возвращает изменяемую копию builtinOutboundTags.
func builtinOutboundTagSet() map[string]bool {
	out := make(map[string]bool, len(builtinOutboundTags))
	for tag := range builtinOutboundTags {
		out[tag] = true
	}
	return out
}

// outboundGraphEdge — зависимость outbound'а from от to: detour или член /
// default композита. Именно эти связи sing-box обходит при старте
// (adapter/outbound/manager.go: Dependencies) и падает на цикле.
type outboundGraphEdge struct {
	slot   Slot
	from   string
	to     string
	inRule string
}

// appendOutboundGraphEdges добавляет в edges зависимости outbound'ов (или
// endpoint'ов) одного слота. section — "outbounds" / "endpoints", для
// человекочитаемого места в ошибке. Встроенные теги пропускаются: у них нет
// своих зависимостей, цикла через них быть не может.
func appendOutboundGraphEdges(edges map[string][]outboundGraphEdge, slot Slot, items []outboundJSON, section string) {
	add := func(from, to, inRule string) {
		if to == "" || builtinOutboundTags[to] {
			return
		}
		edges[from] = append(edges[from], outboundGraphEdge{slot: slot, from: from, to: to, inRule: inRule})
	}
	for i, ob := range items {
		if ob.Tag == "" {
			continue
		}
		add(ob.Tag, ob.Detour, fmt.Sprintf("%s[%d=%q].detour", section, i, ob.Tag))
		for j, m := range ob.Outbounds {
			add(ob.Tag, m, fmt.Sprintf("%s[%d=%q].outbounds[%d]", section, i, ob.Tag, j))
		}
		add(ob.Tag, ob.Default, fmt.Sprintf("%s[%d=%q].default", section, i, ob.Tag))
	}
}

// detectOutboundCycles ищет циклы в графе зависимостей outbound'ов по всем
// включённым слотам (DFS с тремя цветами). `sing-box check` циклы не ловит —
// движок падает только на старте ("circular outbound dependency"), поэтому
// без этой проверки цикл, собранный из разных слотов, уронил бы sing-box
// целиком. Одна ошибка на каждое обратное ребро; порядок детерминирован.
func detectOutboundCycles(edges map[string][]outboundGraphEdge) []ValidationError {
	if len(edges) == 0 {
		return nil
	}
	nodes := make([]string, 0, len(edges))
	for tag := range edges {
		nodes = append(nodes, tag)
	}
	sort.Strings(nodes)

	const (
		white = iota
		gray
		black
	)
	color := make(map[string]int, len(nodes))
	var path []string
	var errs []ValidationError

	var visit func(u string)
	visit = func(u string) {
		color[u] = gray
		path = append(path, u)
		for _, e := range edges[u] {
			switch color[e.to] {
			case gray:
				start := max(slices.Index(path, e.to), 0)
				cycle := append(slices.Clone(path[start:]), e.to)
				errs = append(errs, ValidationError{
					Slot:    e.slot,
					Kind:    "circular-outbound",
					Tag:     e.from,
					InRule:  e.inRule,
					Message: "circular outbound dependency: " + strings.Join(cycle, " -> "),
				})
			case white:
				visit(e.to)
			}
		}
		path = path[:len(path)-1]
		color[u] = black
	}
	for _, n := range nodes {
		if color[n] == white {
			visit(n)
		}
	}
	return errs
}
