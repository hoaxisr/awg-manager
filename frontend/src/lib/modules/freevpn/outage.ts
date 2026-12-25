// Что не так с подключением и что с этим делает роутер — словами. Часы — роутера: время последней проверки,
// а не браузера; пересчитывается с каждой проверкой, поэтому таймера нет.
import { m } from '$lib/i18n';
import type { TunnelCheck } from './api';
import { errorText } from './errors';
import { cityName } from './places';
import type { WarpRow } from './view';

/** «14 минут», «2 часа»: после «не отвечает», «работает», «через». */
export function duration(sec: number): string {
	if (sec < 60) return m.m_freevpn_less_minute();
	if (sec < 3600) return m.m_freevpn_minutes({ count: Math.floor(sec / 60) });
	if (sec < 86400) return m.m_freevpn_hours({ count: Math.floor(sec / 3600) });
	return m.m_freevpn_days({ count: Math.floor(sec / 86400) });
}

/** «каждые 30 секунд». */
export function every(sec: number): string {
	if (sec === 60) return m.m_freevpn_every_minute();
	return sec % 60 === 0 ? m.m_freevpn_every_minutes({ count: sec / 60 }) : m.m_freevpn_every_seconds({ count: sec });
}

/** Сколько работает нынешний сервер; пусто — неизвестно либо сейчас не работает. */
export function serverAge(row: WarpRow): string {
	const since = row.auto?.since;
	if (since === undefined || row.status !== 'working' || row.check?.state !== 'ok' || !row.check.last) return '';
	const age = row.check.last.at - since;
	return age < 0 ? '' : m.m_freevpn_server_for({ time: duration(age) });
}

/** Задержка последней проверки; пусто — проверки сейчас нет или она разошлась с «Работает»: одиночная неудача — ещё не обрыв. */
export function latencyText(check: TunnelCheck | null): string {
	if (!check?.last || !['ok', 'down'].includes(check.state)) return '';
	const { latencyMs, ok } = check.last;
	if (latencyMs !== undefined) return m.m_freevpn_ms({ ms: latencyMs });
	return ok ? '' : m.m_freevpn_check_silent();
}

/** Почему подключение не работает — без точки: за этим бывает продолжение. */
export function downReason(check: TunnelCheck, locale: string): string {
	const { last, failingSince } = check;
	if (last?.cause === 'not_warp') return m.m_freevpn_down_bypass();
	if (last?.cause === 'skipped_place') {
		const colo = last.colo ?? '';
		return m.m_freevpn_down_moved({ city: cityName(colo, locale) || colo });
	}
	return m.m_freevpn_down_silent({ time: duration((last?.at ?? 0) - (failingSince ?? last?.at ?? 0)) });
}

/** Общий текст этого отказа зовёт проверить введённое, а здесь негодно сохранённое. */
const searchError = (code: string) => (code === 'freevpn.invalid_input' ? m.m_freevpn_fail_saved_data() : errorText(code));

export interface Outage {
	title: string;
	text: string;
}

/** `null` — рассказывать не о чем. */
export function outage(row: WarpRow, locale: string): Outage | null {
	const { check, auto, status } = row;
	if (!check || (status !== 'noLink' && status !== 'swapping')) return null;
	const cause = check.last?.cause ?? 'no_link';

	if (status === 'swapping') {
		if (!auto?.enabled) return { title: m.m_freevpn_down_stopping(), text: '' };
		// Новый сервер уже стоит: прежняя неудача — не о нём.
		if (check.state !== 'down') return { title: m.m_freevpn_down_placed(), text: m.m_freevpn_down_search_hint() };
		// Сервер ответил посреди поиска: счёт неудач начался заново, но обрыв кончится только второй удачей.
		if (cause === 'no_link' && check.fails < check.settings.failThreshold) return { title: m.m_freevpn_down_searching_only(), text: m.m_freevpn_down_search_hint() };
		const why = cause === 'no_link' ? m.m_freevpn_down_times({ count: check.fails }) : `${downReason(check, locale)}.`;
		return { title: `${why} ${m.m_freevpn_down_searching()}`, text: m.m_freevpn_down_search_hint() };
	}

	// Модуль помнит попытку и после обрыва, к которому она относилась. Срок следующей есть, только пока обрыв тот же:
	// возврат прежнего сервера начинает серию неудач заново, уже после попытки.
	const current =
		auto?.nextIn !== undefined || (check.failingSince !== undefined && (auto?.lastAttempt?.at ?? 0) >= check.failingSince);
	const attempt = current ? auto?.lastAttempt : undefined;
	const empty = attempt?.result === 'empty';
	const { intervalSec, failThreshold } = check.settings;
	const recheck = every(intervalSec);
	const text: string[] = [];
	if (cause === 'skipped_place') text.push(m.m_freevpn_down_moved_text());
	if (auto && !auto.enabled) text.push(m.m_freevpn_down_manual());
	if (auto?.phase === 'queued') {
		text.push(m.m_freevpn_down_queued());
	} else {
		if (empty && cause === 'no_link') text.push(m.m_freevpn_down_provider());
		if (attempt?.errorCode === 'freevpn.key_in_use' && cause !== 'no_link' && auto?.nextIn === undefined) {
			// Связь есть, а искать можно только ключом этого подключения: поиск не начинали.
			if (auto?.enabled) text.push(m.m_freevpn_down_no_key());
		} else if (attempt?.result === 'failed') {
			text.push(m.m_freevpn_down_search_failed({ reason: searchError(attempt.errorCode) }));
		}
		text.push(
			auto?.enabled && auto.nextIn !== undefined
				? m.m_freevpn_down_recheck_next({ every: recheck, time: duration(Math.max(60, auto.nextIn * intervalSec * failThreshold)) })
				: m.m_freevpn_down_recheck({ every: recheck }),
		);
	}
	return { title: `${downReason(check, locale)}${empty ? m.m_freevpn_down_none_found() : ''}.`, text: text.join(' ') };
}
