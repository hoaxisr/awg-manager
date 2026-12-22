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
	// Сервер смешивает тексты для человека (по-русски) и внутренние (латиницей).
	if (text && (locale.current !== 'ru' || /[а-яё]/i.test(text))) return { reason: text };
	return { reason: m.failure_technical(), details: text || undefined };
}

/** Уведомление об отказе: «Не удалось …: причина», техническое — под раскрытием. */
export function notifyFailure(message: (reason: string) => string, e: unknown): void {
	const f = failure(e);
	notifications.error(message(f.reason), { details: f.details });
}
