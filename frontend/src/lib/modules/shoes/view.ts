// Вид экрана маршрутизации — чистые функции от снимков состояния, модели, узлов движка и туннелей ядра.
// Слов здесь нет: виды и числа, слова — в компонентах.
import type { CoreTunnel, Group, Model, Nodes, Rule, RuleSet, ShoesState, Target } from './api';
import { listUsers, noTarget, type Draft } from './model';

export type Mode = 'off' | 'busy' | 'starting' | 'on' | 'failed' | 'noEngine';

export type TunnelUse = 'ok' | 'starting' | 'stopped' | 'failed' | 'deleted' | 'unknown';

/** Что осталось за показанным: ещё сайты, списки, адреса; `more` — условия разного вида; `listContent` — показан только список. */
export type RestKind = 'none' | 'sites' | 'lists' | 'nets' | 'more' | 'listContent';

export interface TunnelView {
	kind: 'tunnel';
	id: string;
	name: string;
	use: TunnelUse;
	delayMs: number | null;
}

export type TargetView =
	| { kind: 'direct' | 'block' | 'none' }
	| TunnelView
	| { kind: 'group'; tag: string; title: string; now: TunnelView | null; live: boolean };

export interface RuleRow {
	/** Что в `what`: имена сайтов, названия списков или адреса; `none` — таких условий нет. */
	whatKind: 'sites' | 'lists' | 'nets' | 'none';
	what: string[];
	rest: RestKind;
	restCount: number;
	marks: ('quic' | 'sources')[];
	target: TargetView;
}

export function mode(s: ShoesState): Mode {
	const { held, holder, lock } = s.right;
	if (s.engine.status !== 'ready') return 'noEngine';
	if (lock !== null || (holder !== null && !held)) return 'busy';
	if (!held) return 'off';
	if (s.ready) return 'on';
	// `shoes.exited` при живом процессе — упал и уже запущен снова.
	return (s.running || s.starting) && (!s.lastError || s.lastError.code === 'shoes.exited') ? 'starting' : 'failed';
}

/**
 * Почему туннель не работает, знает ядро: у модуля без связи (`unavailableTunnels`) и остановленный, и тот, что ещё
 * подключается. `external` — интерфейс поднят не ядром, но работает.
 */
export function tunnelUse(id: string, s: ShoesState | null, tunnels: CoreTunnel[] | null): TunnelUse {
	const known = tunnels?.find((t) => t.id === id);
	if (tunnels && !known) return 'deleted';
	const cut = s?.unavailableTunnels.includes(id);
	if (!known) return cut ? 'failed' : 'unknown';
	if (known.state === 'error') return 'failed';
	if (known.state === 'stopped' || known.state === 'starting') return known.state;
	// Уже поднялся, но движок его ещё не подхватил.
	return cut ? 'starting' : 'ok';
}

/**
 * Ядро судит по рукопожатию: туннель, по которому давно ничего не шло, для него снова подключается. Движок через него
 * прошёл — туннель работает. Без связи (`unavailableTunnels`) и пока идёт новая проверка (`checking`) задержка — о прошлом.
 */
export function passable(
	tunnels: CoreTunnel[] | null,
	s: ShoesState | null,
	nodes: Nodes | null,
	checking: string[],
): CoreTunnel[] | null {
	const passed = (id: string) =>
		!s?.unavailableTunnels.includes(id) &&
		!checking.includes(id) &&
		answering(s, nodes)?.tunnels.some((t) => t.id === id && t.delayMs !== null);
	return tunnels?.map((t) => (t.state === 'starting' && passed(t.id) ? { ...t, state: 'running' } : t)) ?? null;
}

/** Туннели для выбора: все известные ядру, а без его ответа — те, что уже есть в настройках. `own` — уже выбранные: остаются, даже если туннель удалён. */
export function tunnelIds(m: Model, tunnels: CoreTunnel[] | null, own: string[]): string[] {
	const known = tunnels?.map((t) => t.id) ?? [...namedTunnels(m), ...m.groups.flatMap((g) => g.members), ...m.ruleSets.flatMap((x) => x.via ?? [])];
	return [...new Set([...known, ...own])];
}

const namedTunnels = (m: Model) =>
	[...m.rules.map((r) => r.target), m.fallback].flatMap((t) => (typeof t === 'object' && 'tunnel' in t && !noTarget(t) ? [t.tunnel] : []));

export function tunnelName(id: string, tunnels: CoreTunnel[] | null): string {
	return tunnels?.find((t) => t.id === id)?.name ?? id;
}

export function titleOf(x: { tag: string; title?: string }): string {
	return x.title || x.tag;
}

/** Движок не отвечает — прежний ответ о его узлах устарел. */
const answering = (s: ShoesState | null, nodes: Nodes | null) => (s?.ready === false ? null : nodes);

function tunnelView(id: string, s: ShoesState | null, nodes: Nodes | null, tunnels: CoreTunnel[] | null): TunnelView {
	const delayMs = answering(s, nodes)?.tunnels.find((t) => t.id === id)?.delayMs ?? null;
	return { kind: 'tunnel', id, name: tunnelName(id, tunnels), use: tunnelUse(id, s, tunnels), delayMs };
}

export function targetView(
	t: Target,
	m: Model,
	s: ShoesState | null,
	nodes: Nodes | null,
	tunnels: CoreTunnel[] | null,
): TargetView {
	if (t === 'direct' || t === 'block') return { kind: t };
	if (noTarget(t)) return { kind: 'none' };
	if ('tunnel' in t) return tunnelView(t.tunnel, s, nodes, tunnels);
	const group = m.groups.find((g) => g.tag === t.group);
	const { tunnel, live } = group ? groupNow(group, s, nodes) : { tunnel: null, live: false };
	return {
		kind: 'group',
		tag: t.group,
		title: group ? titleOf(group) : t.group,
		now: tunnel === null ? null : tunnelView(tunnel, s, nodes, tunnels),
		live,
	};
}

const SHOWN = 2;

export function ruleRow(
	r: Rule,
	m: Model,
	s: ShoesState | null,
	nodes: Nodes | null,
	tunnels: CoreTunnel[] | null,
): RuleRow {
	const lists = r.ruleSets.map((tag) => titleOf(m.ruleSets.find((x) => x.tag === tag) ?? { tag }));
	const conditions = [
		{ kind: 'sites', values: [...r.domainSuffixes, ...r.domains] },
		{ kind: 'lists', values: lists },
		{ kind: 'nets', values: r.ipCidrs },
	] as const;
	const [first, ...others] = conditions.filter((c) => c.values.length > 0);
	const marks: RuleRow['marks'] = [];
	if (r.quic) marks.push('quic');
	if (r.sources.length > 0) marks.push('sources');
	const target = targetView(r.target, m, s, nodes, tunnels);
	if (!first) return { whatKind: 'none', what: [], rest: 'none', restCount: 0, marks, target };

	const restCount = [first, ...others].reduce((n, c) => n + c.values.length, 0) - Math.min(first.values.length, SHOWN);
	let rest: RestKind = 'none';
	if (others.length > 0) rest = 'more';
	else if (restCount > 0) rest = first.kind;
	else if (first.kind === 'lists') rest = 'listContent';
	return { whatKind: first.kind, what: first.values.slice(0, SHOWN), rest, restCount, marks, target };
}

/**
 * Состояние — о сохранённых адресах (`base`), а используется ли список, видно по черновику `d`.
 * Отказ называет один список, а не скачался адрес: он бывает у нескольких. Адрес берётся из модели — в состоянии он без параметров.
 */
export function listStatus(set: RuleSet, base: Model, d: Draft, s: ShoesState | null): 'failed' | 'loaded' | 'unused' | 'unknown' {
	const saved = (tag: string) => base.ruleSets.find((x) => x.tag === tag)?.url;
	const named = s?.lastError?.code === 'shoes.rule_list' ? s.lastError.ruleList?.tag : undefined;
	if (named !== undefined && saved(named) === set.url) return 'failed';
	if (saved(set.tag) === set.url && s?.ruleLists.some((l) => l.tag === set.tag)) return 'loaded';
	return listUsers(d.model, set.tag).length === 0 ? 'unused' : 'unknown';
}

/**
 * Номера правил в состоянии — по сохранённой модели, здесь они переведены в строки черновика: ключ карты,
 * `rule` и `by` (`null` — того правила в черновике нет). `unroutedGone` — сколько правил с отметкой убрано из черновика.
 */
export function warnings(
	s: ShoesState,
	d: Draft,
): {
	overLimit: { tag: string; routes: number }[];
	unroutedByRow: Map<number, ShoesState['unrouted']>;
	unroutedGone: number;
	blocked: string[];
} {
	const rowOf = (rule: number | null | undefined) => {
		const row = d.ruleKeys.findIndex((key) => key !== null && key === rule);
		return row === -1 ? null : row;
	};
	const unroutedByRow = new Map<number, ShoesState['unrouted']>();
	const gone = new Set<number>();
	for (const u of s.unrouted) {
		const row = rowOf(u.rule);
		if (row === null) gone.add(u.rule);
		else unroutedByRow.set(row, [...(unroutedByRow.get(row) ?? []), { ...u, rule: row, by: rowOf(u.by) }]);
	}
	return { overLimit: s.listsOverLimit, unroutedByRow, unroutedGone: gone.size, blocked: s.blocked };
}

/** Туннели модели, которых сам движок не проверяет: участников групп «с наименьшей задержкой» и «запасной» он проверяет. */
export function delayTargets(m: Model): string[] {
	const members = (self: boolean) => m.groups.filter((g) => (g.kind !== 'selector') === self).flatMap((g) => g.members);
	const via = m.ruleSets.flatMap((x) => x.via ?? []);
	const checked = new Set(members(true));
	return [...new Set([...namedTunnels(m), ...members(false), ...via])].filter((id) => !checked.has(id));
}

/** Движок отвечает — туннель, через который группа идёт; нет — сохранённый выбор группы «вручную». */
export function groupNow(g: Group, s: ShoesState | null, nodes: Nodes | null): { tunnel: string | null; live: boolean } {
	const node = answering(s, nodes)?.groups.find((n) => n.tag === g.tag);
	if (node) return { tunnel: node.now, live: true };
	return { tunnel: (g.kind === 'selector' && s?.choices[g.tag]) || null, live: false };
}
