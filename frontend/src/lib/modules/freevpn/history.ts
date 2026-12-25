// Смены сервера подключения: строка подробного вида и таблица истории.
import { formatLocale, m } from '$lib/i18n';
import type { StatusDotVariant } from '$lib/components/ui';
import type { AutoswapRow, CheckCause, SwapRecord } from './api';
import { cityName } from './places';

/** Сервер: город, а если он неизвестен — адрес без порта. */
export interface Place {
	text: string;
	address: boolean;
}

export interface HistoryRow {
	when: string;
	from: Place;
	/** Нет — сервер остался прежним. */
	to: Place | null;
	why: string;
	outcome: { dot: StatusDotVariant | null; text: string };
}

export function serverPlace(colo: string, endpoint: string, locale: string): Place {
	const city = cityName(colo, locale) || colo;
	return city ? { text: city, address: false } : { text: endpoint.replace(/:\d+$/, ''), address: true };
}

/** Дата пуста — сегодня; год — только не нынешний. */
function when(at: number): { date: string; time: string } {
	const d = new Date(at * 1000);
	const now = new Date();
	const time = d.toLocaleTimeString(formatLocale(), { hour: '2-digit', minute: '2-digit' });
	if (d.toDateString() === now.toDateString()) return { date: '', time };
	const year = d.getFullYear() === now.getFullYear() ? undefined : 'numeric';
	return { date: d.toLocaleDateString(formatLocale(), { day: 'numeric', month: 'long', year }), time };
}

/** «7 всего, последняя сегодня в 18:36». */
export function swapsText(auto: AutoswapRow): string {
	const last = auto.swaps[0];
	if (!last) return m.m_freevpn_swaps_none();
	const { date, time } = when(last.at);
	return date
		? m.m_freevpn_swaps_on({ count: auto.total, date, time })
		: m.m_freevpn_swaps_today({ count: auto.total, time });
}

function whenText(at: number): string {
	const { date, time } = when(at);
	return date ? `${date}, ${time}` : m.m_freevpn_swaps_today_at({ time });
}

const WHY: Record<CheckCause, () => string> = {
	no_link: m.m_freevpn_swap_silent,
	skipped_place: m.m_freevpn_swap_moved,
	not_warp: m.m_freevpn_swap_bypass,
};
const whyText = (cause?: CheckCause) => (cause ? WHY[cause] : m.m_freevpn_swap_auto)();

function swapWhy({ auto, cause, movedTo }: SwapRecord, locale: string): string {
	if (!auto) return m.m_freevpn_swap_manual();
	if (cause === 'skipped_place' && movedTo) return m.m_freevpn_swap_moved_to({ city: cityName(movedTo, locale) || movedTo });
	return whyText(cause);
}

function outcome({ auto, verdict, closed, pingMs }: SwapRecord): HistoryRow['outcome'] {
	const ms = pingMs ? m.m_freevpn_ms({ ms: pingMs }) : '';
	// Ручную смену проверка не оценивает.
	if (!auto) return { dot: null, text: ms || '—' };
	if (verdict === 'works') return { dot: 'success', text: pingMs ? m.m_freevpn_swap_works_ms({ ms: pingMs }) : m.m_freevpn_swap_works() };
	if (verdict === 'not_working') return { dot: 'error', text: m.m_freevpn_swap_not_working() };
	if (closed) return { dot: 'muted', text: m.m_freevpn_swap_closed() };
	return { dot: 'warning', text: m.m_freevpn_swap_waiting() };
}

/** Последний поиск ничего не нашёл: о нём — первая строка истории. */
export function emptySearch(auto: AutoswapRow): AutoswapRow['lastAttempt'] | null {
	return auto.lastAttempt?.result === 'empty' ? auto.lastAttempt : null;
}

/** `now` — нынешний сервер подключения: при пустом поиске остался он. */
export function historyRows(auto: AutoswapRow, now: { colo: string; endpoint: string }, locale: string): HistoryRow[] {
	const empty = emptySearch(auto);
	const rows = auto.swaps.map((s) => ({
		when: whenText(s.at),
		from: serverPlace(s.oldColo ?? '', s.oldEndpoint, locale),
		to: serverPlace(s.colo ?? '', s.newEndpoint, locale),
		why: swapWhy(s, locale),
		outcome: outcome(s),
	}));
	if (!empty) return rows;
	return [
		{
			when: whenText(empty.at),
			from: serverPlace(now.colo, now.endpoint, locale),
			to: null,
			why: whyText(empty.cause),
			outcome: { dot: 'error', text: m.m_freevpn_swap_none() },
		},
		...rows,
	];
}
