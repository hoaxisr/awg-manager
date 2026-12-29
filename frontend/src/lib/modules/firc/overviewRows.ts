// Прокси FIRC строками «Обзора».
import { countryOf } from '$lib/components/routing/proxy';
import { proxyMeta, type OverviewProxy } from '$lib/components/routing/proxy/overview';
import { m } from '$lib/i18n';
import { badgeOf, nodesView, titleOf } from './tunnelCards';
import type { TunnelConfig, TunnelLive } from './tunnelTypes';

export interface RowState {
	/** Чей выключатель крутится. */
	changing: string | null;
	locked: boolean;
}

/** Узлы, что туннель берёт. */
const taken = (live: TunnelLive | undefined) =>
	(live?.nodes ?? []).filter((n) => n.state !== 'excluded' && n.state !== 'skipped').length;

function metaOf(t: TunnelConfig, live: TunnelLive | undefined, name: string): string {
	if (t.desync) return name === m.m_firc_desync_name() ? m.m_firc_desync_note() : m.m_firc_desync_name();
	return proxyMeta(new Set(t.sources?.map((s) => s.kind)), taken(live));
}

export function overviewRows(tunnels: TunnelConfig[], states: TunnelLive[], { changing, locked }: RowState): OverviewProxy[] {
	return tunnels.map((t) => {
		const live = states.find((s) => s.id === t.id);
		const name = titleOf(t);
		const [now] = t.enable && !t.desync ? nodesView(live, [], t.sources).active : [];
		return {
			id: t.id,
			name,
			href: `/engine/firc/proxy/${t.id}`,
			meta: metaOf(t, live, name),
			badge: badgeOf(t, live),
			// Узел один — «через него» ничего не добавляет.
			via: now && taken(live) > 1 ? countryOf(now.name).name : undefined,
			ms: now?.ms,
			silent: live?.status === 'no_node',
			on: t.enable,
			busy: changing === t.id,
			locked,
		};
	});
}
