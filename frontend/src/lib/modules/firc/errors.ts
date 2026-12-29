// Отказы модуля — словами; то, что сказал модуль или fircd, — под «Подробности» (B17: не в журнал и не в заголовок).
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { reasonOf } from './strategyReasons';

const TEXTS: Record<string, () => string> = {
	'firc.not_ready': m.m_firc_error_not_ready,
	'firc.owner_user': m.m_firc_error_owner_user,
	'firc.busy': m.m_firc_error_busy,
	'firc.daemon': m.m_firc_error_daemon,
	'firc.upstream_unavailable': m.m_firc_error_upstream,
	'firc.package_failed': m.m_firc_error_package,
	'firc.launch_failed': m.m_firc_error_launch,
	'firc.stop_failed': m.m_firc_error_stop,
	'firc.up_to_date': m.m_firc_up_to_date,
	'firc.not_queued': m.m_firc_not_queued,
};

/** Ответа не было: оборвалась сеть или его подменил промежуточный сервер. Чем кончилось дело, он не говорит. */
export const isLost = (e: unknown) => !(e instanceof ApiError) || e.code === 'bad_response';

/** Без слов: вход показывает оболочка. */
const SILENT = ['auth_required', 'session_expired'];

/** В адресе списка или подписки бывает личный ключ: в текст ошибки он не идёт. */
export const withoutUrls = (text: string) => text.replace(/\b[a-z][a-z0-9+.-]*:\/\/[^\s"'<>]+/gi, (url) => `…${closing(url)}`);

/** Скобка фразы, прилипшая к адресу: закрывающая без пары в самом адресе, с точкой или запятой за ней. */
function closing(url: string): string {
	const extra = url.split(')').length - url.split('(').length;
	const tail = /(\)[.,:;]*)*$/.exec(url)![0].match(/\)[.,:;]*/g) ?? [];
	return extra > 0 ? tail.slice(-extra).join('') : '';
}

export interface ErrorView {
	text: string;
	details: string | null;
	/** `info` — ответ, а не сбой. */
	tone: 'error' | 'info';
}

export function errorView(e: unknown): ErrorView | null {
	const details = withoutUrls(e instanceof Error ? e.message : String(e));
	if (e instanceof ApiError && SILENT.includes(e.code)) return null;
	if (!(e instanceof ApiError) || isLost(e)) return { text: m.m_firc_error_lost(), details, tone: 'error' };
	const holder = e.code === 'conflict' ? (e.details?.lock ?? e.details?.holder) : undefined;
	if (typeof holder === 'string') return { text: m.m_firc_error_conflict({ name: holder }), details, tone: 'error' };
	// Без кода, а встречается чаще всех: узнаётся по точному тексту и статусу.
	if (e.code === 'firc.daemon' && e.status === 503 && e.message === 'tunnels are not running')
		return { text: m.m_firc_error_tunnels_off(), details, tone: 'error' };
	const said = (e.code === 'firc.daemon' && e.details) || {};
	const name = typeof said.name === 'string' ? said.name : '';
	// Имя уже в начале фразы — вторым разом после причины оно лишнее.
	const reason = reasonOf(said.code, said.arg === name ? '' : said.arg) ?? (TEXTS[e.code] ?? m.m_firc_error_other)();
	const text = name ? m.m_firc_way_refused({ name, reason }) : reason;
	return { text, details, tone: e.code === 'firc.up_to_date' || e.code === 'firc.not_queued' ? 'info' : 'error' };
}

/** Поле, которое назвал `fircd` в отказе: `check`, `rules[2].answer`; `null` — отказ не о поле. */
export function refusedField(e: unknown): string | null {
	const field = e instanceof ApiError && e.code === 'firc.daemon' ? e.details?.field : undefined;
	return typeof field === 'string' ? field : null;
}
