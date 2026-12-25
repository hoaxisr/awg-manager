// Лента проверок подключения: столбцы, доля удачных, тексты. Без Svelte и запросов.
import { formatLocale, m } from '$lib/i18n';
import type { CheckCause, CheckEntry } from './api';
import { cityName } from './places';

/** Столбцов в ленте. */
export const SLOTS = 20;
/** Выше — «медленно». */
const SLOW_MS = 140;

export interface Bar {
	key: number;
	kind: 'ok' | 'slow' | 'fail';
	/** Высота, % от ленты. */
	height: number;
	/** Первая проверка нового сервера. */
	serverChanged: boolean;
	text: string;
}

/** Проба, а не пауза: на паузе туннель не работает или у роутера нет интернета, и сервер ни при чём. */
const isCheck = (e: CheckEntry) => e.threshold > 0 && e.transition !== 'paused';

/** Последние проверки из известных и пришедших: без пауз и повторов, по порядку. */
export function mergeChecks(known: CheckEntry[], fresh: CheckEntry[]): CheckEntry[] {
	const byNumber = new Map([...known, ...fresh].filter(isCheck).map((e) => [e.n, e]));
	// По времени, а не по номеру: после перезапуска ядра номера начинаются заново.
	return [...byNumber.values()].sort((a, b) => a.at - b.at || a.n - b.n).slice(-SLOTS);
}

/** Неудача — во всю высоту; редкие секундные задержки сжаты, чтобы обычные оставались различимы. */
function barHeight(e: CheckEntry): number {
	if (!e.ok) return 100;
	const ms = e.latencyMs ?? 0;
	if (ms <= 20) return 42;
	if (ms <= 300) return 42 + Math.round(((ms - 20) / 280) * 40);
	return 82 + Math.round(Math.min(1, (ms - 300) / 1200) * 14);
}

export const CAUSE: Record<CheckCause, () => string> = {
	no_link: m.m_freevpn_check_silent,
	skipped_place: m.m_freevpn_check_skipped,
	not_warp: m.m_freevpn_check_bypass,
};

const isSlow = (e: CheckEntry) => e.ok && (e.latencyMs ?? 0) > SLOW_MS;

function barText(e: CheckEntry, slow: boolean, locale: string): string {
	const time = new Date(e.at * 1000).toLocaleTimeString(formatLocale(), { hour: '2-digit', minute: '2-digit' });
	const parts = [
		e.ok ? (e.latencyMs === undefined ? m.m_freevpn_check_ok() : m.m_freevpn_ms({ ms: e.latencyMs })) : CAUSE[e.cause ?? 'no_link'](),
		slow ? m.m_freevpn_check_slow() : '',
		cityName(e.colo ?? '', locale) || e.colo,
		e.serverChanged ? m.m_freevpn_check_changed() : '',
	];
	return `${time} — ${parts.filter(Boolean).join(', ')}`;
}

export function strip(entries: CheckEntry[], locale: string): Bar[] {
	return mergeChecks([], entries).map((e) => {
		const slow = isSlow(e);
		return {
			key: e.n,
			kind: e.ok ? (slow ? 'slow' : 'ok') : 'fail',
			height: barHeight(e),
			serverChanged: e.serverChanged ?? false,
			text: barText(e, slow, locale),
		};
	});
}

export interface CheckStats {
	okPct: number;
	/** Задержка удачных проверок, мс; нули — удачных не было. */
	avg: number;
	min: number;
	max: number;
	/** Удачных, но медленных. */
	slow: number;
	/** Коды городов, через которые выходили, без повторов. */
	cities: string[];
}

/** О тех же проверках, что в ленте; `null` — их ещё не было. */
export function stats(entries: CheckEntry[]): CheckStats | null {
	const checks = mergeChecks([], entries);
	if (checks.length === 0) return null;
	const ok = checks.filter((e) => e.ok);
	const ms = ok.flatMap((e) => e.latencyMs ?? []);
	return {
		okPct: Math.round((ok.length / checks.length) * 100),
		avg: ms.length ? Math.round(ms.reduce((a, b) => a + b, 0) / ms.length) : 0,
		min: ms.length ? Math.min(...ms) : 0,
		max: Math.max(0, ...ms),
		slow: ok.filter(isSlow).length,
		cities: [...new Set(checks.flatMap((e) => e.colo || []))],
	};
}

export function percent(okPct: number, locale: string): string {
	return (okPct / 100).toLocaleString(locale, { style: 'percent' });
}

/** То, что лента показывает цветом и высотой, — словами. */
export function summary(s: CheckStats, locale: string): string {
	return [
		m.m_freevpn_checks_summary({ percent: percent(s.okPct, locale) }),
		s.slow > 0 ? m.m_freevpn_checks_summary_slow({ count: s.slow }) : '',
		s.avg > 0 ? m.m_freevpn_checks_summary_delay(s) : '',
		s.cities.length > 0
			? m.m_freevpn_checks_summary_cities({ cities: s.cities.map((c) => cityName(c, locale) || c).join(', ') })
			: '',
	]
		.filter(Boolean)
		.join(' ');
}
