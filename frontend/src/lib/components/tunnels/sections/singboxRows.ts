import { m } from '$lib/i18n';
import { formatBitRate } from '$lib/utils/format';
import { singboxDelayFromHistory, type SingboxDelayState } from '$lib/utils/singboxDelay';
import { subscriptionName } from '$lib/utils/subscriptionMember';
import type { SingboxTunnel } from '$lib/types';
import type { SubscriptionActiveCardVM } from '$lib/components/subscriptions/subscriptionVMs';
import type { RowTone, TunnelRowView } from '../table/types';

/** Что строкам Sing-box нужно от раздела (имя и сервер — по ключу строки). */
export interface SingboxRowHandlers {
	openTunnel(tag: string): void;
	openSubscription(id: string): void;
	serverVisible(key: string): boolean;
	toggleServer(key: string): void;
	latestRate(tag: string): { rx: number; tx: number };
}

const PROTOCOL: Record<string, string> = {
	vless: 'VLESS',
	hysteria2: 'Hysteria2',
	trojan: 'Trojan',
	shadowsocks: 'Shadowsocks',
	naive: 'Naive',
	mieru: 'Mieru',
	trusttunnel: 'TrustTunnel',
};

const DELAY_TONE: Record<SingboxDelayState, RowTone> = {
	ok: 'success',
	slow: 'warning',
	fail: 'danger',
	unknown: 'muted',
	stopped: 'muted',
};

/** Метка протокола; неизвестный (новее фронта) — с заглавной буквы. */
export function protocolLabel(protocol: string | undefined): string {
	if (!protocol) return '—';
	return PROTOCOL[protocol] ?? protocol.charAt(0).toUpperCase() + protocol.slice(1);
}

function delayState(history: number[] | undefined, running: boolean): TunnelRowView['state'] {
	const d = singboxDelayFromHistory(history ?? [], { running });
	const tone = DELAY_TONE[d.state];
	if (d.state === 'stopped') return { label: m.singbox_stopped_pill(), tone };
	if (d.state === 'unknown') return { label: '—', tone };
	if (d.state === 'fail') return { label: m.tunnels_state_delay_timeout(), tone };
	if (d.latest === undefined || d.latest <= 0) return { label: m.ping_status_checking(), tone };
	return { label: m.tunnels_state_delay_ms({ ms: d.latest }), tone };
}

export function rateText(rate: { rx: number; tx: number }): string {
	return `↓ ${formatBitRate(rate.rx)} ↑ ${formatBitRate(rate.tx)}`;
}

function server(host: string, port: number, key: string, h: SingboxRowHandlers): TunnelRowView['server'] {
	return { host, port: String(port), hidden: !h.serverVisible(key), ontoggle: () => h.toggleServer(key) };
}

/**
 * Строки раздела Sing-box: выходы-туннели, затем активные узлы подписок.
 * delays — история замеров по тегу (последнее значение — текущая задержка).
 */
export function singboxRows(
	tunnels: SingboxTunnel[],
	activeCards: SubscriptionActiveCardVM[],
	h: SingboxRowHandlers,
	delays: Map<string, number[]>,
): TunnelRowView[] {
	const own = tunnels.map((t): TunnelRowView => ({
		key: t.tag,
		name: t.tag,
		onopen: () => h.openTunnel(t.tag),
		type: protocolLabel(t.protocol),
		server: server(t.server, t.port, t.tag, h),
		state: delayState(delays.get(t.tag), t.running === true),
		traffic: rateText(h.latestRate(t.tag)),
	}));
	const nodes = activeCards.map(({ subscription: s, activeMember: n }): TunnelRowView => {
		const key = `sub:${s.id}`;
		return {
			key,
			name: n.label?.trim() || n.tag,
			onopen: () => h.openSubscription(s.id),
			type: protocolLabel(n.protocol),
			typeSub: subscriptionName(s),
			server: server(n.server, n.port, key, h),
			state: s.lastError
				? { label: s.lastError, tone: 'danger', title: s.lastError }
				: delayState(delays.get(n.tag), true),
			traffic: rateText(h.latestRate(n.tag)),
		};
	});
	return [...own, ...nodes];
}
