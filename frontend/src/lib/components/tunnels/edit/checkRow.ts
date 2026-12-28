// Запись журнала проверок туннеля — словами.
import type { CheckEntry } from '$lib/api/tunnels';
import { CHECK_CAUSE } from '$lib/utils/checkCause';
import { formatMs } from '$lib/utils/format';
import { m } from '$lib/i18n';

export interface CheckRow {
	state: 'ok' | 'err' | 'off';
	result: string;
	details: string;
}

export function checkRow(e: CheckEntry): CheckRow {
	// Пробы не было: туннель опустили или проверить попросили опущенный.
	const details = e.threshold === 0 ? m.tunnel_check_not_running() : detailsOf(e);
	if (e.transition === 'paused') return { state: 'off', result: m.tunnel_check_paused(), details };
	if (e.threshold === 0) return { state: 'off', result: m.tunnel_check_skipped(), details };
	if (!e.ok) return { state: 'err', result: CHECK_CAUSE[e.cause ?? 'no_link'](), details };
	return { state: 'ok', result: e.transition === 'recovered' ? m.tunnel_check_recovered() : m.tunnel_check_ok(), details };
}

function detailsOf(e: CheckEntry): string {
	return [
		e.latencyMs === undefined ? '' : formatMs(e.latencyMs),
		e.colo,
		e.error,
		e.serverChanged ? m.tunnel_check_server_changed() : '',
	]
		.filter(Boolean)
		.join(' · ');
}
