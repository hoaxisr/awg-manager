// Отказ для показа человеку: причина по-русски и отдельно — технический текст.
import { locale, m } from '$lib/i18n';
import { ApiNetworkError, ApiRawResponseError } from '$lib/api/clientCore';
import { notifications } from '$lib/stores/notifications';

export interface Failure {
	/** Причина словами, без заглавной буквы и точки. */
	reason: string;
	/** Что ответил сервер дословно — под «Подробности». */
	details?: string;
}

export function failure(e: unknown): Failure {
	const text = (e instanceof Error ? e.message : String(e ?? '')).trim();
	// Ответа не было вовсе: общий клиент бросает своё, голый fetch — TypeError.
	if (e instanceof ApiNetworkError) return { reason: m.failure_no_answer() };
	if (e instanceof TypeError) return { reason: m.failure_no_answer(), details: text || undefined };
	// Ответ не от API — его тело человеку ни к чему.
	if (e instanceof ApiRawResponseError) return { reason: e.reason, details: e.body || undefined };
	// Причина уже словами; в `cause` — ответ сервера, из которого она взята.
	if (e instanceof Error && e.cause instanceof Error) return { reason: text, details: e.cause.message.trim() || undefined };
	// Сервер смешивает тексты для человека (по-русски) и внутренние (латиницей).
	if (text && (locale.current !== 'ru' || /\p{Script=Cyrillic}/u.test(text))) return { reason: text };
	return { reason: m.failure_technical(), details: text || undefined };
}

/** Уведомление об отказе: «Не удалось …: причина», техническое — под раскрытием. */
export function notifyFailure(message: (reason: string) => string, e: unknown): void {
	const f = failure(e);
	notifications.error(message(f.reason), { details: f.details });
}

/** Переключатель не сработал: «Не удалось включить/выключить «имя»: причина». */
export function notifyToggleFailure(name: string, on: boolean, e: unknown): void {
	notifyFailure((reason) => (on ? m.tunnels_start_failed({ name, reason }) : m.tunnels_stop_failed({ name, reason })), e);
}

export function notifyDeleteFailure(name: string, e: unknown): void {
	notifyFailure((reason) => m.tunnels_delete_failed({ name, reason }), e);
}

/** Действие без имени: «Не удалось обновить ключи Reality: причина». action — фраза целиком. */
export function notifyActionFailure(action: string, e: unknown): void {
	notifyFailure((reason) => m.failure_action({ action, reason }), e);
}

/** Причина одной строкой — для мест без раскрытия «Подробности»: технический текст в скобках. */
export function reasonText(e: unknown): string {
	const f = failure(e);
	return f.details ? `${f.reason} (${f.details})` : f.reason;
}

/** То же с тем, что не вышло: «Не сохранено: причина». action — фраза целиком. */
export function failureText(action: string, e: unknown): string {
	return m.failure_action({ action, reason: reasonText(e) });
}
