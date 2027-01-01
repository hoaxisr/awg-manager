// Что не так с подключением и что с этим делает роутер — словами. Часы — роутера: время последней проверки,
// а не браузера; пересчитывается с каждой проверкой, поэтому таймера нет.
import { m } from '$lib/i18n';
import { formatDuration, formatEvery } from '$lib/utils/format';
import type { StatusCode, TunnelCheck } from './api';
import { errorText } from './errors';
import { cityName } from './places';
import type { VpnRow } from './rows';

/** Сколько работает нынешний сервер; пусто — неизвестно либо сейчас не работает. */
export function serverAge(row: VpnRow): string {
	const since = row.auto?.since;
	if (since === undefined || row.status.code !== 'working' || row.check?.state !== 'ok' || !row.check.last) return '';
	const age = row.check.last.at - since;
	return age < 0 ? '' : m.m_freevpn_server_for({ time: formatDuration(age) });
}

/** Почему подключение не работает — без точки: за этим бывает продолжение. */
export function downReason(check: TunnelCheck, locale: string): string {
	const { last, failingSince } = check;
	if (last?.cause === 'not_warp') return m.m_freevpn_down_bypass();
	if (last?.cause === 'skipped_place') {
		const colo = last.colo ?? '';
		return m.m_freevpn_down_moved({ city: cityName(colo, locale) || colo });
	}
	return m.m_freevpn_down_silent({ time: formatDuration((last?.at ?? 0) - (failingSince ?? last?.at ?? 0)) });
}

/** Общий текст этого отказа зовёт проверить введённое, а здесь негодно сохранённое. */
export const searchError = (code: string) => (code === 'freevpn.invalid_input' ? m.m_freevpn_fail_saved_data() : errorText(code));

export interface Outage {
	title: string;
	text: string;
}

const DOWN: StatusCode[] = ['no_link', 'moved', 'not_warp'];

/** `null` — рассказывать не о чем. */
export function outage(row: VpnRow, locale: string): Outage | null {
	const { check, auto } = row;
	const swapping = row.status.code === 'swapping';
	// Поток проверок опережает состояние: сервер, который уже ответил, не молчит.
	const down = DOWN.includes(row.status.code) && check?.state === 'down' && !check.last?.ok;
	if (!check || !(down || swapping)) return null;
	const cause = check.last?.cause ?? 'no_link';

	if (swapping) {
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
	const exhausted = auto?.exhausted === true;
	const { intervalSec, failThreshold } = check.settings;
	const recheck = formatEvery(intervalSec);
	const text: string[] = [];
	if (cause === 'skipped_place') text.push(m.m_freevpn_down_moved_text());
	if (auto && !auto.enabled) text.push(m.m_freevpn_down_manual());
	if (auto?.phase === 'queued') {
		text.push(m.m_freevpn_down_queued());
	} else {
		if (exhausted) text.push(m.m_freevpn_down_exhausted());
		if ((empty || exhausted) && cause === 'no_link') text.push(m.m_freevpn_down_provider({ vpn: row.vpn }));
		if (attempt?.errorCode === 'freevpn.key_in_use' && cause !== 'no_link' && auto?.nextIn === undefined) {
			// Связь есть, а искать можно только ключом этого подключения: поиск не начинали.
			if (auto?.enabled) text.push(m.m_freevpn_down_no_key());
		} else if (attempt?.result === 'failed' && !exhausted) {
			text.push(m.m_freevpn_down_search_failed({ reason: searchError(attempt.errorCode) }));
		}
		text.push(
			auto?.enabled && auto.nextIn !== undefined
				? m.m_freevpn_down_recheck_next({ every: recheck, time: formatDuration(Math.max(60, auto.nextIn * intervalSec * failThreshold)) })
				: m.m_freevpn_down_recheck({ every: recheck }),
		);
	}
	return { title: `${downReason(check, locale)}${empty ? m.m_freevpn_down_none_found() : ''}.`, text: text.join(' ') };
}
