// Состояние подключения — подпись и цвет, одни в подробном виде и в таблице.
import { m } from '$lib/i18n';
import type { StatusDotVariant } from '$lib/components/ui';
import type { TunnelStatus, WarpRow } from './view';

export const STATUS: Record<TunnelStatus, { text: () => string; badge: 'ok' | 'warn' | 'off' | 'err'; dot: StatusDotVariant }> = {
	working: { text: m.m_freevpn_status_working, badge: 'ok', dot: 'success' },
	connecting: { text: m.m_freevpn_status_connecting, badge: 'warn', dot: 'warning' },
	checking: { text: m.m_freevpn_status_checking, badge: 'warn', dot: 'warning' },
	swapping: { text: m.m_freevpn_status_swapping, badge: 'warn', dot: 'warning' },
	noLink: { text: m.m_freevpn_status_no_link, badge: 'err', dot: 'error' },
	paused: { text: m.m_freevpn_status_paused, badge: 'off', dot: 'muted' },
	off: { text: m.m_freevpn_status_off, badge: 'off', dot: 'muted' },
	error: { text: m.m_freevpn_status_error, badge: 'err', dot: 'error' },
};

/** «Нет связи» — только если её нет: переехавший сервер и сервер без WARP отвечают. */
export function statusText(row: WarpRow): string {
	const cause = row.status === 'noLink' ? row.check?.last?.cause : undefined;
	if (cause === 'skipped_place') return m.m_freevpn_status_moved();
	if (cause === 'not_warp') return m.m_freevpn_status_bypass();
	return STATUS[row.status].text();
}
