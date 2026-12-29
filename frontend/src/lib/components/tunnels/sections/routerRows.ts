// Строки раздела «Туннели роутера»: порядок, поиск и что в ячейках.
import type { RouterTunnel } from '$lib/api/routerTunnels';
import { applyDirection, compareString } from '$lib/utils/tunnelTableSort';
import { stateStatus } from '$lib/utils/tunnelState';
import { matchQuery } from '../tunnelPageSelectors';
import type { TunnelRowView } from '../table/types';
import { handshakeText, rateText, splitEndpoint, TONE } from './awgRows';

export const routerHref = (id: string) => `/tunnels/router/${encodeURIComponent(id)}`;

/** Числа в именах и id — как числа: `compareString` так и сравнивает. */
export function sortFilterRouter(list: RouterTunnel[], query: string, asc: boolean): RouterTunnel[] {
	return list
		.filter((t) => matchQuery([t.name, t.endpoint, t.id], query))
		.sort((a, b) => applyDirection(compareString(a.name, b.name) || compareString(a.id, b.id), asc));
}

/** «↓ … ↑ …»; счётчиков не прочитали — прочерк. */
export const routerTraffic = (t: RouterTunnel): string => (t.rx === undefined || t.tx === undefined ? '—' : rateText(t.rx, t.tx));

export function routerRows(
	list: RouterTunnel[],
	view: { visible: Record<string, boolean>; toggle: (id: string) => void },
): TunnelRowView[] {
	return list.map((t) => {
		const st = stateStatus(t.state);
		return {
			key: t.id,
			name: t.name,
			href: routerHref(t.id),
			type: t.awg ? 'AmneziaWG' : 'WireGuard',
			typeSub: t.id,
			server: t.endpoint
				? { ...splitEndpoint(t.endpoint), hidden: !view.visible[t.id], ontoggle: () => view.toggle(t.id) }
				: undefined,
			state: { label: st.text(), tone: TONE[st.tone] ?? 'muted' },
			cells: { handshake: handshakeText(t.handshake) },
			traffic: routerTraffic(t),
		};
	});
}
