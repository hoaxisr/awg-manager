// Строки клиентов сервера для общей таблицы.
import { QrCode } from 'lucide-svelte';
import { rateText, splitEndpoint, handshakeText } from '$lib/components/tunnels/sections/awgRows';
import type { TunnelRowView } from '$lib/components/tunnels/table/types';
import { m } from '$lib/i18n';
import type { PeerView, ServerState } from './types';

/** «10.8.0.4 · сеть 192.168.5.0/24»; сетей несколько — первая и «ещё N». */
function address(p: PeerView): string {
	const [net, ...rest] = p.remoteSubnets;
	const nets = net && (rest.length ? m.m_awgserver_nets({ net, more: rest.length }) : m.m_awgserver_net({ net }));
	// Без ключа клиента файла и QR-кода не сделать.
	return [p.address, nets, !p.hasSecret && m.m_awgserver_only_client()].filter(Boolean).join(' · ');
}

function link(p: PeerView, server: ServerState): TunnelRowView['state'] {
	const behind = p.remoteSubnets.length > 0;
	if (!p.enabled) return { label: m.m_awgserver_peer_off(), tone: 'muted', sub: behind ? m.m_awgserver_net_off() : undefined };
	const offline = { label: m.m_awgserver_offline(), tone: 'muted', dot: true } as const;
	if (server === 'missing') return { ...offline, sub: m.m_awgserver_no_server() };
	// Модуль живых данных не прислал: «не на связи» было бы выдумкой.
	if (p.online === undefined) return { label: '—', tone: 'muted', wide: true };
	const seen = p.handshake ? handshakeText(p.handshake) : m.m_awgserver_never();
	if (!p.online) return { ...offline, sub: [seen, behind && m.m_awgserver_net_unreachable()].filter(Boolean).join(' · ') };
	const from = p.endpoint && splitEndpoint(p.endpoint).host;
	return { label: m.m_awgserver_online(), tone: 'success', dot: true, sub: [seen, from].filter(Boolean).join(' · ') };
}

export function clientRows(
	peers: PeerView[],
	server: ServerState,
	busy: Record<string, boolean>,
	toggle: (peer: PeerView, on: boolean) => void,
	open: (peer: PeerView) => void,
	conf: (peer: PeerView) => void,
): TunnelRowView[] {
	return peers.map((p) => {
		const rate =
			p.enabled && server !== 'missing' && p.rx !== undefined && p.tx !== undefined ? rateText(p.rx, p.tx) : undefined;
		return {
			key: p.id,
			name: p.name,
			onopen: () => open(p),
			quick: p.hasSecret ? { label: m.m_awgserver_conf(), icon: QrCode, onclick: () => conf(p) } : undefined,
			sub: address(p),
			toggle: { checked: p.enabled, busy: busy[p.id], disabled: server === 'missing', onchange: () => toggle(p, !p.enabled) },
			state: link(p, server),
			traffic: rate ?? '—',
			// Прочерк на телефоне занимал бы свою строку.
			trafficWide: !rate,
		};
	});
}
