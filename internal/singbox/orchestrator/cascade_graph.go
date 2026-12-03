package orchestrator

import (
	"encoding/json"
	"fmt"
	"slices"
	"sort"
	"strings"
)

// OutboundEdgeOverride задаёт актуальный список исходящих зависимостей для
// тега Tag при симуляции графа до сохранения изменений (например, желаемый
// detour, пока на диске он временно деградирован в "block", или новый
// состав сводной группы).
type OutboundEdgeOverride struct {
	Tag     string
	Targets []string
}

type outboundGraphEdge struct {
	slot   Slot
	from   string
	to     string
	inRule string
}

var builtinOutboundTags = map[string]bool{
	"direct": true,
	"block":  true,
	"dns":    true,
}

// detectOutboundCycles выполняет 3-цветный DFS по графу outbound-зависимостей
// (detour + члены/default композитов) во всех включённых слотах и возвращает
// ValidationError(Kind="circular-outbound") для каждого обнаруженного цикла.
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
		white = 0
		gray  = 1
		black = 2
	)
	color := make(map[string]int, len(nodes))
	path := make([]string, 0, 16)
	var errs []ValidationError

	var visit func(u string)
	visit = func(u string) {
		color[u] = gray
		path = append(path, u)
		for _, e := range edges[u] {
			v := e.to
			if v == "" || builtinOutboundTags[v] {
				continue
			}
			switch color[v] {
			case gray:
				start := slices.Index(path, v)
				if start < 0 {
					start = 0
				}
				cycle := make([]string, 0, len(path)-start+1)
				cycle = append(cycle, path[start:]...)
				cycle = append(cycle, v)
				errs = append(errs, ValidationError{
					Slot:    e.slot,
					Kind:    "circular-outbound",
					Tag:     e.from,
					InRule:  e.inRule,
					Message: fmt.Sprintf("circular outbound dependency: %s", strings.Join(cycle, " -> ")),
				})
			case white:
				if _, hasOut := edges[v]; hasOut {
					visit(v)
				}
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

func appendOutboundGraphEdges(edges map[string][]outboundGraphEdge, slot Slot, items []outboundJSON, section string) {
	for i, ob := range items {
		if ob.Tag == "" {
			continue
		}
		if ob.Detour != "" && !builtinOutboundTags[ob.Detour] {
			edges[ob.Tag] = append(edges[ob.Tag], outboundGraphEdge{
				slot:   slot,
				from:   ob.Tag,
				to:     ob.Detour,
				inRule: fmt.Sprintf("%s[%d=%q].detour", section, i, ob.Tag),
			})
		}
		for j, m := range ob.Outbounds {
			if m == "" || builtinOutboundTags[m] {
				continue
			}
			edges[ob.Tag] = append(edges[ob.Tag], outboundGraphEdge{
				slot:   slot,
				from:   ob.Tag,
				to:     m,
				inRule: fmt.Sprintf("%s[%d=%q].outbounds[%d]", section, i, ob.Tag, j),
			})
		}
		if ob.Default != "" && !builtinOutboundTags[ob.Default] {
			edges[ob.Tag] = append(edges[ob.Tag], outboundGraphEdge{
				slot:   slot,
				from:   ob.Tag,
				to:     ob.Default,
				inRule: fmt.Sprintf("%s[%d=%q].default", section, i, ob.Tag),
			})
		}
	}
}

// collectEffectiveGraphLocked собирает направленный граф зависимостей
// (tag -> []targetTag) по активным слотам с учётом переданных overrides.
// Caller MUST hold o.mu.
func (o *Orchestrator) collectEffectiveGraphLocked(overrides []OutboundEdgeOverride) map[string][]string {
	forward := make(map[string][]string)
	for _, meta := range KnownSlots() {
		if _, ok := o.slots[meta.Slot]; !ok || !o.enabled[meta.Slot] {
			continue
		}
		data, err := o.readActiveBytes(meta.Slot)
		if err != nil || len(data) == 0 {
			continue
		}
		var c slotConfig
		if json.Unmarshal(data, &c) != nil {
			continue
		}
		collectSlotForwardEdges(forward, c.Outbounds)
		collectSlotForwardEdges(forward, c.Endpoints)
	}
	for _, ov := range overrides {
		if ov.Tag == "" {
			continue
		}
		var filtered []string
		for _, t := range ov.Targets {
			if t != "" && !builtinOutboundTags[t] {
				filtered = append(filtered, t)
			}
		}
		if len(filtered) == 0 {
			delete(forward, ov.Tag)
		} else {
			forward[ov.Tag] = filtered
		}
	}
	return forward
}

func collectSlotForwardEdges(forward map[string][]string, items []outboundJSON) {
	for _, ob := range items {
		if ob.Tag == "" {
			continue
		}
		var next []string
		if ob.Detour != "" && !builtinOutboundTags[ob.Detour] {
			next = append(next, ob.Detour)
		}
		for _, m := range ob.Outbounds {
			if m != "" && !builtinOutboundTags[m] {
				next = append(next, m)
			}
		}
		if ob.Default != "" && !builtinOutboundTags[ob.Default] && !slices.Contains(next, ob.Default) {
			next = append(next, ob.Default)
		}
		if len(next) > 0 {
			forward[ob.Tag] = next
		}
	}
}

// CheckOutboundDetour проверяет, создаст ли установка detour=targetTag для
// группы тегов sourceTags (например, [tunnelTag] или [selectorTag, memberTags...])
// цикл в текущем графе outbound'ов с учётом overrides.
func (o *Orchestrator) CheckOutboundDetour(sourceTags []string, targetTag string, overrides ...OutboundEdgeOverride) error {
	targetTag = strings.TrimSpace(targetTag)
	if targetTag == "" || builtinOutboundTags[targetTag] || len(sourceTags) == 0 {
		return nil
	}
	sourceSet := make(map[string]bool, len(sourceTags))
	var firstSource string
	for _, s := range sourceTags {
		s = strings.TrimSpace(s)
		if s == "" {
			continue
		}
		if firstSource == "" {
			firstSource = s
		}
		if s == targetTag {
			return fmt.Errorf("циклическая зависимость outbound: %s -> %s", s, targetTag)
		}
		sourceSet[s] = true
	}
	if len(sourceSet) == 0 {
		return nil
	}

	o.mu.Lock()
	forward := o.collectEffectiveGraphLocked(overrides)
	o.mu.Unlock()

	if path := findPathToAny(forward, targetTag, sourceSet); len(path) > 0 {
		end := path[len(path)-1]
		return fmt.Errorf("циклическая зависимость outbound: %s -> %s", end, strings.Join(path, " -> "))
	}
	return nil
}

// CheckGraphOverrides проверяет граф целиком (с применёнными overrides) на
// наличие любых циклов. Используется при изменении сводных групп (AggregateGroup).
func (o *Orchestrator) CheckGraphOverrides(overrides ...OutboundEdgeOverride) error {
	o.mu.Lock()
	forward := o.collectEffectiveGraphLocked(overrides)
	o.mu.Unlock()

	edges := make(map[string][]outboundGraphEdge, len(forward))
	for from, targets := range forward {
		for _, to := range targets {
			edges[from] = append(edges[from], outboundGraphEdge{from: from, to: to})
		}
	}
	errs := detectOutboundCycles(edges)
	if len(errs) > 0 {
		return fmt.Errorf("%s", errs[0].Message)
	}
	return nil
}

// CyclicDetourTargets возвращает карту candidateTag -> описание цепочки цикла
// для всех тегов, выбор которых как detour для любого из sourceTags приведёт
// к циклу в текущем графе (с учётом overrides).
func (o *Orchestrator) CyclicDetourTargets(sourceTags []string, overrides ...OutboundEdgeOverride) map[string]string {
	result := make(map[string]string)
	sourceSet := make(map[string]bool, len(sourceTags))
	for _, s := range sourceTags {
		s = strings.TrimSpace(s)
		if s != "" {
			sourceSet[s] = true
		}
	}
	if len(sourceSet) == 0 {
		return result
	}

	o.mu.Lock()
	forward := o.collectEffectiveGraphLocked(overrides)
	o.mu.Unlock()

	// Строим обратный граф и ищем кратчайшие пути из всех вершин к любому из sourceTags.
	rev := make(map[string][]string, len(forward))
	for from, targets := range forward {
		for _, to := range targets {
			rev[to] = append(rev[to], from)
		}
	}

	nextHop := make(map[string]string)
	queue := make([]string, 0, len(sourceSet))
	sortedSources := make([]string, 0, len(sourceSet))
	for s := range sourceSet {
		sortedSources = append(sortedSources, s)
	}
	sort.Strings(sortedSources)
	for _, s := range sortedSources {
		result[s] = fmt.Sprintf("%s -> %s", s, s)
		nextHop[s] = ""
		queue = append(queue, s)
	}

	for len(queue) > 0 {
		cur := queue[0]
		queue = queue[1:]
		preds := rev[cur]
		if len(preds) > 1 {
			cp := slices.Clone(preds)
			sort.Strings(cp)
			preds = cp
		}
		for _, prev := range preds {
			if _, seen := nextHop[prev]; seen {
				continue
			}
			nextHop[prev] = cur
			queue = append(queue, prev)
		}
	}

	for node, hop := range nextHop {
		if sourceSet[node] {
			continue
		}
		chain := []string{node}
		cur := hop
		for cur != "" {
			chain = append(chain, cur)
			cur = nextHop[cur]
		}
		end := chain[len(chain)-1]
		result[node] = fmt.Sprintf("%s -> %s", end, strings.Join(chain, " -> "))
	}
	return result
}

func findPathToAny(forward map[string][]string, start string, goals map[string]bool) []string {
	parent := map[string]string{start: ""}
	queue := []string{start}
	for len(queue) > 0 {
		cur := queue[0]
		queue = queue[1:]
		if goals[cur] {
			var rev []string
			for x := cur; x != ""; x = parent[x] {
				rev = append(rev, x)
			}
			slices.Reverse(rev)
			return rev
		}
		for _, next := range forward[cur] {
			if _, seen := parent[next]; seen {
				continue
			}
			parent[next] = cur
			queue = append(queue, next)
		}
	}
	return nil
}
