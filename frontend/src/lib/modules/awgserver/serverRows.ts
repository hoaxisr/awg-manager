// Строки списка серверов для общей таблицы.
import type { TunnelRowView } from '$lib/components/tunnels/table/types';
import { m } from '$lib/i18n';
import { modeName, serverOn, serverReason, serverState } from './serverState';
import type { ServerRow } from './types';

export const serverHref = (id: string) => `/servers/wireguard/${encodeURIComponent(id)}`;

/** «на связи» известно только по живому серверу и когда модуль его прислал. */
function clientsText(s: ServerRow): string {
	return s.online !== undefined && serverOn(s.state)
		? m.m_awgserver_clients_online({ online: s.online, total: s.peers })
		: m.m_awgserver_clients_total({ total: s.peers });
}

export function serverRows(
	list: ServerRow[],
	busy: Record<string, boolean>,
	toggle: (row: ServerRow, on: boolean) => void,
): TunnelRowView[] {
	return list.map((s) => {
		const state = serverState(s.state);
		const on = serverOn(s.state);
		return {
			key: s.id,
			name: s.name,
			href: serverHref(s.id),
			sub: [`${s.address}/${s.prefix}`, s.mode && modeName(s.mode)].filter(Boolean).join(' · '),
			toggle: {
				checked: on,
				mixed: s.state === 'unknown',
				busy: busy[s.id],
				disabled: s.state === 'missing' || s.state === 'unknown',
				onchange: () => toggle(s, !on),
			},
			state: {
				label: state.text(),
				tone: state.tone,
				badge: state.badge,
				sub: serverReason(s.reason),
				// Восстанавливает страница сервера: там виден итог.
				action: s.state === 'missing' && s.restorable !== false ? { label: m.m_awgserver_restore(), href: serverHref(s.id) } : undefined,
			},
			cells: { clients: clientsText(s), endpoint: s.endpoint ?? '—' },
		};
	});
}
