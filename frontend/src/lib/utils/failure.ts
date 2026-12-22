// Отказ для показа человеку: причина по-русски и отдельно — технический текст.
import { locale, m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';

export interface Failure {
	/** Причина словами, без заглавной буквы и точки. */
	reason: string;
	/** Что ответил сервер дословно — под «Подробности». */
	details?: string;
}

export function failure(e: unknown): Failure {
	const text = (e instanceof Error ? e.message : String(e ?? '')).trim();
	// fetch бросает TypeError, когда ответа не было вовсе.
	if (e instanceof TypeError) return { reason: m.failure_no_answer(), details: text || undefined };
	// Ответ не от API (clientCore: api_server_error_text) — тело ответа человеку ни к чему.
	const raw = /^([^:]+ \(\d{3}\)): (.+)$/s.exec(text);
	if (raw) return { reason: raw[1], details: raw[2] };
	// Сервер смешивает тексты для человека (по-русски) и внутренние (латиницей).
	if (text && (locale.current !== 'ru' || /[а-яё]/i.test(text))) return { reason: text };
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

/** Действие без имени: «Не удалось обновить ключи Reality: причина». */
export function notifyActionFailure(action: string, e: unknown): void {
	notifyFailure((reason) => m.failure_action({ action, reason }), e);
}
