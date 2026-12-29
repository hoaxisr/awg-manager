// Вид экрана маршрутизации — чистые функции от снимков состояния, модели, узлов движка и туннелей ядра.
// Слов здесь нет (кроме имени неизвестного прокси): виды и числа, слова — в компонентах.
// `tunnels` — туннели, подключения роутера и прокси (`withProxies`).
import { m } from '$lib/i18n';
import type { CoreTunnel, Group, Model, Nodes, Rule, RuleSet, ShoesState, Target } from './api';
import { ruleIcons } from './icons';
import { groupTunnels, ifaceOf, listUsers, memberKey, noTarget, proxyOf, type Draft } from './model';

export type Mode = 'off' | 'busy' | 'starting' | 'on' | 'failed' | 'noEngine';

export type TunnelUse = 'ok' | 'starting' | 'stopped' | 'failed' | 'deleted' | 'unknown' | 'off';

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
	| { kind: 'group'; tag: string; title: string; icon?: string; now: TunnelView | null; live: boolean };

export interface RuleRow {
	/** Что в `what`: имена сайтов, названия списков или адреса; `none` — таких условий нет. */
	whatKind: 'sites' | 'lists' | 'nets' | 'none';
	what: string[];
	/** Сколько условий этого вида всего: в `what` — первые. */
	count: number;
	/** Сколько условий другого вида. */
	others: number;
	icons: string[];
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
	// О прокси известно только, есть ли он и включён ли.
	if (proxyOf(id) !== null) return !tunnels ? 'unknown' : !known ? 'deleted' : known.enabled ? 'unknown' : 'off';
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
	const known = tunnels?.map((t) => t.id) ?? [...namedTunnels(m), ...m.groups.flatMap(groupTunnels), ...m.ruleSets.flatMap((x) => x.via ?? [])];
	return [...new Set([...known, ...own])];
}

const namedTunnels = (m: Model) =>
	[...m.rules.map((r) => r.target), m.fallback].flatMap((t) => {
		if (typeof t !== 'object' || 'group' in t || 'proxy' in t || noTarget(t)) return [];
		return [memberKey(t)];
	});

export function tunnelName(id: string, tunnels: CoreTunnel[] | null): string {
	return tunnels?.find((t) => t.id === id)?.name ?? (proxyOf(id) === null ? (ifaceOf(id) ?? id) : m.m_shoes_proxy_unnamed());
}

/** Вторая строка подключения роутера: его id, если имя — описание. */
export function ifaceNote(id: string, tunnels: CoreTunnel[] | null): string | undefined {
	const iface = ifaceOf(id);
	return iface === null || iface === tunnelName(id, tunnels) ? undefined : iface;
}

export function titleOf(x: { tag: string; title?: string }): string {
	return x.title || x.tag;
}

/** Движок не отвечает — прежний ответ о его узлах устарел. */
const answering = (s: ShoesState | null, nodes: Nodes | null) => (s?.ready === false ? null : nodes);

export function tunnelView(id: string, s: ShoesState | null, nodes: Nodes | null, tunnels: CoreTunnel[] | null): TunnelView {
	const answer = answering(s, nodes);
	const proxy = proxyOf(id);
	const node = answer?.proxies.find((p) => p.id === proxy);
	const delayMs =
		(proxy === null ? answer?.tunnels.find((t) => t.id === id) : node?.nodes.find((n) => n.key === node.now))?.delayMs ?? null;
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
	if (!('group' in t)) return tunnelView(memberKey(t), s, nodes, tunnels);
	const group = m.groups.find((g) => g.tag === t.group);
	const { tunnel, live } = group ? groupNow(group, s, nodes) : { tunnel: null, live: false };
	return {
		kind: 'group',
		tag: t.group,
		title: group ? titleOf(group) : t.group,
		icon: group?.icon,
		now: tunnel === null ? null : tunnelView(tunnel, s, nodes, tunnels),
		live,
	};
}

/** Столько имён помещается в строке правила. */
const SHOWN = 3;

export function ruleRow(
	r: Rule,
	m: Model,
	s: ShoesState | null,
	nodes: Nodes | null,
	tunnels: CoreTunnel[] | null,
): RuleRow {
	const lists = r.ruleSets.map((tag) => titleOf(m.ruleSets.find((x) => x.tag === tag) ?? { tag }));
	const conditions = [
		{ kind: 'lists', values: lists },
		{ kind: 'sites', values: [...r.domainSuffixes, ...r.domains] },
		{ kind: 'nets', values: r.ipCidrs },
	] as const;
	const [first, ...others] = conditions.filter((c) => c.values.length > 0);
	const marks: RuleRow['marks'] = [];
	if (r.quic) marks.push('quic');
	if (r.sources.length > 0) marks.push('sources');
	return {
		whatKind: first?.kind ?? 'none',
		what: first?.values.slice(0, SHOWN) ?? [],
		count: first?.values.length ?? 0,
		others: others.reduce((n, c) => n + c.values.length, 0),
		icons: ruleIcons(r, m),
		marks,
		target: targetView(r.target, m, s, nodes, tunnels),
	};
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
	const members = (self: boolean) => m.groups.filter((g) => (g.kind !== 'selector') === self).flatMap(groupTunnels);
	const via = m.ruleSets.flatMap((x) => x.via ?? []);
	const checked = new Set(members(true));
	return [...new Set([...namedTunnels(m), ...members(false), ...via])].filter((id) => !checked.has(id));
}

/** Узлы движка называют участника голым id: прокси отличается тем, что он есть в `nodes.proxies`. */
export function engineKey(id: string, nodes: Nodes | null): string {
	return nodes?.proxies.some((p) => p.id === id) ? memberKey({ proxy: id }) : id;
}

/** Движок отвечает — участник (`memberKey`), через который группа идёт; нет — сохранённый выбор группы «вручную». */
export function groupNow(g: Group, s: ShoesState | null, nodes: Nodes | null): { tunnel: string | null; live: boolean } {
	const node = answering(s, nodes)?.groups.find((n) => n.tag === g.tag);
	if (node) return { tunnel: node.now === null ? null : engineKey(node.now, nodes), live: true };
	const chosen = g.kind === 'selector' ? s?.choices[g.tag] : undefined;
	return { tunnel: chosen ? memberKey(chosen) : null, live: false };
}
