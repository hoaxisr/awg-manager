// Состояние подключения — подпись и цвет, одни в подробном виде и в таблице.
import { m } from '$lib/i18n';
import type { StatusDotVariant } from '$lib/components/ui';
import type { TunnelStatus } from './view';

export const STATUS: Record<TunnelStatus, { text: () => string; badge: 'ok' | 'warn' | 'off' | 'err'; dot: StatusDotVariant }> = {
	working: { text: m.m_freevpn_status_working, badge: 'ok', dot: 'success' },
	connecting: { text: m.m_freevpn_status_connecting, badge: 'warn', dot: 'warning' },
	off: { text: m.m_freevpn_status_off, badge: 'off', dot: 'muted' },
	error: { text: m.m_freevpn_status_error, badge: 'err', dot: 'error' },
};
