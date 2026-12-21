import { m } from '$lib/i18n';
import { formatBitRate, formatDuration } from '$lib/utils/format';
import type { FircClient } from '$lib/api/clientFirc';
import type { FircRouteState, FircRouteTunnel } from '$lib/types/firc';
import type { RowTone, TunnelRowViewFull } from '../table/types';

export function fircStateView(state: FircRouteState | undefined, now: number): { label: string; tone: RowTone } {
	if (!state) return { label: m.tunnels_firc_state_none(), tone: 'muted' };
	switch (state.status) {
		case 'up':
			return {
				label: m.tunnels_firc_state_up({ since: formatDuration(Math.max(0, now - state.since)) }),
				tone: 'success',
			};
		case 'starting':
			return { label: m.tunnels_firc_state_starting(), tone: 'warning' };
		case 'waiting':
			return { label: m.tunnels_firc_state_waiting(), tone: 'warning' };
		case 'backoff':
			return { label: m.tunnels_firc_state_backoff(), tone: 'warning' };
		case 'no_node':
			return { label: m.tunnels_firc_state_no_node(), tone: 'warning' };
		case 'uplink_down':
			return { label: m.tunnels_firc_state_uplink_down(), tone: 'warning' };
		case 'bad_config':
			return { label: m.tunnels_firc_state_bad_config(), tone: 'danger' };
		case 'router':
			switch (state.router?.state) {
				case 'ready':
					return { label: m.tunnels_firc_state_router_ready(), tone: 'success' };
				case 'failed':
					return { label: m.tunnels_firc_state_router_failed(), tone: 'danger' };
				case 'foreign':
					return { label: m.tunnels_firc_state_router_foreign(), tone: 'warning' };
				default:
					return { label: m.tunnels_firc_state_router_pending(), tone: 'warning' };
			}
		default:
			return { label: m.tunnels_firc_state_off(), tone: 'muted' };
	}
}

function fircNodeLabel(s: FircRouteState | undefined): string {
	const active = s?.active?.[0];
	if (!s || !active) return '—';
	const idx = s.nodes.findIndex((n) => n.name === active);
	return idx < 0 ? active : `${active} · ${m.tunnels_firc_node_of({ n: idx + 1, total: s.nodes.length })}`;
}

export function fircRouteRows(
	tunnels: FircRouteTunnel[],
	states: FircRouteState[],
	opts: { now: number; query: string; busy: boolean; ontoggle: (id: string) => void; onopen: (id: string) => void },
): TunnelRowViewFull[] {
	const byId = new Map(states.map((s) => [s.id, s]));
	const q = opts.query.trim().toLowerCase();
	return tunnels
		.filter((t) => !q || t.description.toLowerCase().includes(q) || t.device.toLowerCase().includes(q))
		.map((t) => {
			const s = byId.get(t.id);
			return {
				key: t.id,
				name: t.description || t.device,
				onopen: () => opts.onopen(t.id),
				toggle: { checked: t.enable, disabled: opts.busy, onchange: () => opts.ontoggle(t.id) },
				type: t.device,
				typeSub: s?.router?.name ? m.tunnels_firc_in_router({ name: s.router.name }) : undefined,
				state: fircStateView(s, opts.now),
				node: fircNodeLabel(s),
				traffic: s ? `↓ ${formatBitRate(s.rxBps)} ↑ ${formatBitRate(s.txBps)}` : undefined,
			};
		});
}

/** Читает свежий список, меняет только enable у одного туннеля, остальное уходит как пришло. */
export async function setFircRouteEnable(
	api: Pick<FircClient, 'fircGetRouteTunnels' | 'fircPutRouteTunnels'>,
	id: string,
	enable: boolean,
): Promise<void> {
	const list = await api.fircGetRouteTunnels();
	if (!list.some((t) => t.id === id)) throw new Error(m.tunnels_firc_changed());
	await api.fircPutRouteTunnels(list.map((t) => (t.id === id ? { ...t, enable } : t)));
}
