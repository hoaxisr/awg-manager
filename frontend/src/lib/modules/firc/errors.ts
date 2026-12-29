// Отказы модуля — словами; то, что сказал модуль или fircd, — под «Подробности» (B17: не в журнал и не в заголовок).
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';

const TEXTS: Record<string, () => string> = {
	'firc.not_ready': m.m_firc_error_not_ready,
	'firc.owner_user': m.m_firc_error_owner_user,
	'firc.busy': m.m_firc_error_busy,
	'firc.daemon': m.m_firc_error_daemon,
	'firc.upstream_unavailable': m.m_firc_error_upstream,
};

/** Без слов: вход показывает оболочка. */
const SILENT = ['auth_required', 'session_expired'];

/** В адресе списка или подписки бывает личный ключ: в текст ошибки он не идёт. */
export const withoutUrls = (text: string) => text.replace(/\b[a-z][a-z0-9+.-]*:\/\/[^\s"'<>]+/gi, '…');

export function errorView(e: unknown): { text: string; details: string | null } | null {
	const details = withoutUrls(e instanceof Error ? e.message : String(e));
	if (!(e instanceof ApiError)) return { text: m.m_firc_error_other(), details };
	if (SILENT.includes(e.code)) return null;
	const holder = e.code === 'conflict' ? (e.details?.lock ?? e.details?.holder) : undefined;
	if (typeof holder === 'string') return { text: m.m_firc_error_conflict({ name: holder }), details };
	return { text: (TEXTS[e.code] ?? m.m_firc_error_other)(), details };
}
