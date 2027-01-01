// Туннель работает, но отвечает дольше предела: что с этим делает роутер — словами.
import { m } from '$lib/i18n';
import type { AutoswapRow } from './api';
import { searchError, type Outage } from './outage';
import type { VpnRow } from './rows';
import type { Failure } from './view';

/** Поиск, после которого остался нынешний сервер. */
export const NO_FASTER = 'freevpn.no_faster_server';

function slowText({ phase, lastAttempt }: AutoswapRow): string {
	if (phase === 'queued') return m.m_freevpn_down_queued();
	if (phase === 'running') return `${m.m_freevpn_slow_searching()} ${m.m_freevpn_down_search_hint()}`;
	// Прерванный поиск ни о чём не говорит, попытка при обрыве — не о задержке.
	if (!lastAttempt?.slowMs || lastAttempt.result === 'cancelled') return m.m_freevpn_slow_rarely();
	// Искать можно только ключом этого подключения: поиск не начинали.
	if (lastAttempt.errorCode === 'freevpn.key_in_use') return m.m_freevpn_down_no_key();
	const kept = lastAttempt.errorCode === NO_FASTER || lastAttempt.result === 'empty';
	const why = kept ? m.m_freevpn_slow_kept() : m.m_freevpn_down_search_failed({ reason: searchError(lastAttempt.errorCode) });
	return `${why} ${m.m_freevpn_slow_again()}`;
}

/** `null` — рассказывать не о чем: отвечает быстро, предела нет либо сам роутер сервер не меняет. */
export function slowness({ status, check, auto }: VpnRow): Outage | null {
	const max = check?.settings.maxLatencyMs;
	if (status.code !== 'working' || !check?.slow || !max || !auto?.enabled) return null;
	const ms = check.last?.latencyMs ?? auto.lastAttempt?.slowMs;
	return ms === undefined ? null : { title: m.m_freevpn_slow_title({ ms, max }), text: slowText(auto) };
}

/**
 * Кнопка «Сменить сервер» сервера быстрее не нашла: подключение всё ещё на том, который оставили
 * (`startedAt` — начало того поиска; позже сервер могла сменить и автоподмена).
 */
export function keptRow(f: Failure, startedAt: number, rows: VpnRow[]): VpnRow | undefined {
	if (f.code !== NO_FASTER) return undefined;
	return rows.find((r) => r.id === f.targetId && r.status.code === 'working' && (r.auto?.swaps[0]?.at ?? 0) < startedAt);
}
