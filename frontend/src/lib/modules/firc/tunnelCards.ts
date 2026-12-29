// Прокси FIRC словами: свойства общей карточки и строки в ней.
import type { ProxyUse } from '$lib/components/routing/proxy';
import { countryOf } from '$lib/components/routing/proxy';
import { m } from '$lib/i18n';
import { withoutUrls } from './errors';
import { iconsOf } from './listIcons';
import { whyOf } from './nodeWhy';
import { nodeName } from './tunnelSources';
import { ifaceName, type TargetContext } from './targets';
import type { Group } from './groupTypes';
import { missedSites } from './tunnelEdit';
import type { DesyncRow, NodeCheck, PreviewRow, TunnelConfig, TunnelLive, TunnelNode, TunnelSource } from './tunnelTypes';

/** Единственное место, где адрес подписки превращается в текст: без пути, запроса и учётных данных. */
export function hostOf(url: string): string {
	try {
		return new URL(url).host;
	} catch {
		return '';
	}
}

export const titleOf = (t: TunnelConfig) =>
	t.description || hostOf(t.sources?.find((s) => s.url)?.url ?? '') || t.device;

function noteOf(t: TunnelConfig): string {
	if (t.desync) return m.m_firc_desync_note();
	const kinds = new Set(t.sources?.map((s) => s.kind));
	if (kinds.size > 1) return m.m_proxy_by_both();
	if (kinds.has('link')) return m.m_proxy_by_link();
	return m.m_proxy_by_sub();
}

export const cardOf = (t: TunnelConfig) => ({ icon: t.desync ? 'shield' : 'layers', title: titleOf(t), note: noteOf(t) });

type Badge = { state: 'ok' | 'off' | 'warn' | 'err'; text: string };

const DOWN: Record<Exclude<TunnelLive['status'], 'up' | 'off' | 'router'>, [Badge['state'], () => string]> = {
	starting: ['warn', m.m_firc_proxy_starting],
	waiting: ['warn', m.m_firc_proxy_waiting],
	no_node: ['err', m.m_firc_proxy_no_node],
	backoff: ['warn', m.m_firc_proxy_backoff],
	bad_config: ['err', m.m_firc_proxy_bad_config],
	uplink_down: ['err', m.m_firc_proxy_uplink_down],
};

/** Плашка состояния; `undefined` — о туннеле ещё ничего не прочитано. */
export function badgeOf(t: TunnelConfig, live: TunnelLive | undefined): Badge | undefined {
	if (!t.enable) return { state: 'off', text: m.tunnel_state_off() };
	if (!live) return undefined;
	const { status } = live;
	if (status === 'up') return { state: 'ok', text: m.m_firc_state_working() };
	if (status === 'off') return { state: 'off', text: m.tunnel_state_off() };
	if (status === 'router')
		return live.router?.state === 'failed' || live.router?.state === 'foreign'
			? { state: 'err', text: m.m_firc_proxy_router_failed() }
			: { state: 'warn', text: m.m_firc_proxy_router() };
	return { state: DOWN[status][0], text: DOWN[status][1]() };
}

/** Рукопожатие и первый ответ вместе; без ответа задержки нет. */
export const latencyOf = ({ check }: { check?: NodeCheck | null }): number | undefined =>
	check?.firstByteMs == null ? undefined : (check.handshakeMs ?? 0) + check.firstByteMs;

/** Замер по просьбе (предпросмотр) — когда фоновой проверки скорости нет. */
export const speedOf = (node: TunnelNode, preview: PreviewRow | undefined): number | undefined =>
	node.speed?.mbps || preview?.speed?.down || undefined;

export interface CardNode {
	key: string;
	name: string;
	ms?: number;
	mbps?: number;
}

export interface NodesView {
	/** Работающие: первые три. */
	active: CardNode[];
	more: number;
	reserve: string[];
	/** Когда не работает ни один: кто не отвечает и почему. */
	down: { key: string; name: string; why: string }[];
	problems: string[];
	fastest: number;
}

export const ACTIVE_SHOWN = 3;

export function nodesView(live: TunnelLive | undefined, preview: PreviewRow[], sources?: TunnelSource[]): NodesView {
	const measured = new Map(preview.map((r) => [r.key, r]));
	const nodes = (live?.nodes ?? []).map((n) => ({ ...n, name: nodeName(n, sources) }));
	const working = live?.status === 'up' ? nodes.filter((n) => n.state === 'active') : [];
	const view = working.map((n) => ({ key: n.key, name: n.name, ms: latencyOf(n), mbps: speedOf(n, measured.get(n.key)) }));
	return {
		active: view.slice(0, ACTIVE_SHOWN),
		more: Math.max(0, view.length - ACTIVE_SHOWN),
		reserve: nodes.filter((n) => n.state === 'reserve').map((n) => n.name),
		down: working.length
			? []
			: nodes
					.filter((n) => n.state === 'down')
					.slice(0, 2)
					.map((n) => ({ key: n.key, name: n.name, why: whyOf(n.check) ?? m.m_proxy_node_down() })),
		problems: (live?.subscriptions ?? [])
			.filter((s) => s.error)
			.map((s) => m.m_proxy_sub_error({ why: withoutUrls(s.error!) })),
		fastest: Math.max(0, ...view.map((n) => n.mbps ?? 0)),
	};
}

export interface Site {
	key: string;
	protos: string[];
}

/** Открывающиеся сайты: последние — первыми, оба протокола одной строкой. */
export function openSites(rows: DesyncRow[]): Site[] {
	const by = new Map<string, { at: number; protos: string[] }>();
	for (const r of rows) {
		if (r.wins <= 0 || r.closed) continue;
		const site = by.get(r.key) ?? { at: 0, protos: [] };
		by.set(r.key, { at: Math.max(site.at, r.at ?? 0), protos: [...site.protos, (r.proto ?? 'tcp').toUpperCase()] });
	}
	return [...by]
		.sort(([, a], [, b]) => b.at - a.at)
		.map(([key, s]) => ({ key, protos: s.protos.sort().reverse() }));
}

export const SITES_SHOWN = 2;

/** `keys` — сколько имён открывается по словам `fircd`; `rows` — его таблица. Числа друг из друга не выводим. */
export function sitesView(keys: number | undefined, rows: DesyncRow[]) {
	const sites = openSites(rows).slice(0, SITES_SHOWN);
	const open = Math.max(0, (keys ?? 0) - sites.length);
	const missed = missedSites(rows);
	const rest = [open ? m.m_firc_sites_open({ count: open }) : '', missed ? m.m_firc_sites_missed({ count: missed }) : ''];
	return { sites, rest: rest.filter(Boolean).join(', ') };
}

/** Запасной путь по его записи: интерфейс роутера или туннель. */
export function fallbackName(ref: string, ctx: TargetContext): string {
	if (ref.startsWith('iface:')) return ifaceName(ref.slice(6), ctx);
	const other = ctx.tunnels.find((x) => x.id === ref);
	return other ? other.description || other.device : ref;
}

/** Он же для карточки: страна из названия и имя. */
export const fallbackOf = (t: TunnelConfig, ctx: TargetContext): { code: string | null; name: string } | null =>
	t.desyncFallback ? countryOf(fallbackName(t.desyncFallback, ctx)) : null;

/** Выключить занятый группами — с вопросом; `null` — спрашивать не о чем. */
export function offQuestion(t: TunnelConfig, groups: Group[], off: () => void) {
	const names = usedBy(t, groups).map((u) => u.title);
	return names.length ? { name: titleOf(t), groups: names.join(', '), off } : null;
}

export type OffQuestion = NonNullable<ReturnType<typeof offQuestion>>;

/** Переключить прокси: выключение занятого — сначала вопрос, он и возвращается. */
export function turnTunnel(t: TunnelConfig, groups: Group[], on: boolean, go: () => void): OffQuestion | null {
	const asked = on ? null : offQuestion(t, groups, go);
	if (!asked) go();
	return asked;
}

export const usedBy = (t: TunnelConfig, groups: Group[]): ProxyUse[] =>
	groups
		.filter((g) => [g.interface].flat().includes(t.device))
		.map((g) => ({ title: g.name, href: `/engine/firc/groups/${g.id}`, icon: iconsOf(g)[0] }));
