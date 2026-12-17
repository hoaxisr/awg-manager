import { m } from '$lib/i18n';
import type { TunnelListItem } from '$lib/types';

export type AwgPingStatusNote = { text: string; tone: 'recovering' | 'transitional' };
export type AwgPingLabelVariant = 'short' | 'full';

/** Label for the ping row during start / stop / ping-check recovery / broken. */
export function awgPingStatusNote(
	tunnel: Pick<TunnelListItem, 'status' | 'pingCheck' | 'statusDetails'>,
	variant: AwgPingLabelVariant = 'short',
): AwgPingStatusNote | null {
	switch (tunnel.status) {
		case 'starting':
			return { text: m.tunnels_state_starting(), tone: 'transitional' };
		case 'needs_stop':
			return { text: m.ping_status_stopping(), tone: 'transitional' };
		case 'broken':
			// Причина состояния приходит только у обфусцированных туннелей и
			// вытесняет общее «Сломан»: единственный видимый канал — эта метка.
			return { text: tunnel.statusDetails || m.tunnels_state_broken(), tone: 'recovering' };
	}

	if (tunnel.status === 'running' && tunnel.pingCheck.status === 'recovering') {
		const n = tunnel.pingCheck.restartCount;
		if (variant === 'full') {
			return {
				text: n > 0 ? m.ping_status_recovering_count({ count: n }) : m.ping_status_checking(),
				tone: 'recovering',
			};
		}
		return {
			text: n > 0 ? m.ping_status_recovering_short_count({ count: n }) : m.ping_status_recovering(),
			tone: 'recovering',
		};
	}

	return null;
}

export function awgConnectivityCheckEnabled(
	tunnel: Pick<TunnelListItem, 'connectivityCheck'>,
): boolean {
	return (tunnel.connectivityCheck?.method ?? 'http') !== 'disabled';
}

/** Running tunnel with an enabled check that reported no path to the internet. */
export function awgConnectivityDown(
	tunnel: Pick<TunnelListItem, 'status' | 'connectivityCheck'>,
	conn: { connected: boolean; latency?: number | null } | undefined,
): boolean {
	if (tunnel.status !== 'running') return false;
	if (!awgConnectivityCheckEnabled(tunnel)) return false;
	return conn !== undefined && !conn.connected;
}

export function awgShowConnectivityRow(status: string): boolean {
	return (
		status === 'running' ||
		status === 'broken' ||
		status === 'starting' ||
		status === 'needs_stop'
	);
}
