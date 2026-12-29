// Прокси FIRC словами: свойства общей карточки.
import { m } from '$lib/i18n';
import { moreNodes, nodeRow, type ProxyRow, type ProxyUse } from '$lib/components/routing/proxy';
import { withoutUrls } from './errors';
import { ifaceName, type TargetContext } from './targets';
import type { Group } from './groupTypes';
import type { TunnelConfig, TunnelLive } from './tunnelTypes';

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
	if (kinds.size > 1) return m.m_firc_proxy_by_both();
	if (kinds.has('link')) return m.m_firc_proxy_by_link();
	return m.m_firc_proxy_by_sub();
}

const DOWN: Record<Exclude<TunnelLive['status'], 'up' | 'off' | 'router'>, { dot: 'warning' | 'error' | 'muted'; text: () => string }> = {
	starting: { dot: 'muted', text: m.m_firc_proxy_starting },
	waiting: { dot: 'warning', text: m.m_firc_proxy_waiting },
	no_node: { dot: 'error', text: m.m_firc_proxy_no_node },
	backoff: { dot: 'warning', text: m.m_firc_proxy_backoff },
	bad_config: { dot: 'error', text: m.m_firc_proxy_bad_config },
	uplink_down: { dot: 'error', text: m.m_firc_proxy_uplink_down },
};

function statusRow(status: TunnelLive['status'], router?: string): ProxyRow {
	if (status === 'up') return { dot: 'success', title: m.m_firc_state_working() };
	if (status === 'off') return { dot: 'muted', title: m.tunnel_state_off() };
	if (status === 'router')
		return router === 'failed' || router === 'foreign'
			? { dot: 'error', title: m.m_firc_proxy_router_failed() }
			: { dot: 'muted', title: m.m_firc_proxy_router() };
	return { dot: DOWN[status].dot, title: DOWN[status].text() };
}

/** Запасной путь по его записи: интерфейс роутера или туннель. */
export function fallbackName(ref: string, ctx: TargetContext): string {
	if (ref.startsWith('iface:')) return ifaceName(ref.slice(6), ctx);
	const t = ctx.tunnels.find((x) => x.id === ref);
	return t ? t.description || t.device : ref;
}

/** Рукопожатие и первый ответ вместе; без ответа задержки нет. */
const latencyOf = ({ check }: TunnelNode): number | undefined =>
	check?.firstByteMs == null ? undefined : (check.handshakeMs ?? 0) + check.firstByteMs;

export function rowsOfTunnel(t: TunnelConfig, live: TunnelLive | undefined, missed: number, ctx: TargetContext): ProxyRow[] {
	if (!t.enable) return [statusRow('off')];
	if (!live) return [];
	const nodes = live.nodes ?? [];
	const active = live.status === 'up' ? nodes.filter((n) => n.state === 'active') : [];
	const rows = active.length
		? active.map((n) => nodeRow(n.name, latencyOf(n), n.speed?.mbps))
		: [statusRow(live.status, live.router?.state)];

	if (t.desync) {
		if (live.desyncKeys) rows.push({ title: m.m_firc_desync_found({ count: live.desyncKeys }) });
		const via = t.desyncFallback ? fallbackName(t.desyncFallback, ctx) : null;
		if (missed)
			rows.push({
				title: m.m_firc_desync_missed({ count: missed }),
				note: via ? m.m_firc_desync_via({ name: via }) : undefined,
			});
	} else {
		const reserve = nodes.filter((n) => n.state === 'reserve').length;
		if (active.length && reserve) rows.push(moreNodes(reserve));
		for (const sub of live.subscriptions ?? [])
			if (sub.error) rows.push({ dot: 'error', title: m.m_firc_proxy_sub_failed(), note: withoutUrls(sub.error) });
	}
	return rows;
}

export const usedBy = (t: TunnelConfig, groups: Group[]): ProxyUse[] =>
	groups
		.filter((g) => [g.interface].flat().includes(t.device))
		.map((g) => ({ title: g.name, href: `/engine/firc/groups/${g.id}` }));

export const cardOf = (t: TunnelConfig) => ({ icon: t.desync ? 'shield' : 'layers', title: titleOf(t), note: noteOf(t) });
