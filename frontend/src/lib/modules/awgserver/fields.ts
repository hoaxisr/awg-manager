// Отказ у своего поля: модуль называет его в `details.field` — именем из тела запроса.
import { ApiError } from '$lib/api/core';
import { reasonText } from '$lib/utils/failure';

export const fieldOf = (e: unknown): string | undefined =>
	e instanceof ApiError && typeof e.details?.field === 'string' ? e.details.field : undefined;

/** Текст отказа, если он об одном из `fields`. */
export const errorAt = (e: unknown, ...fields: string[]) => (fields.includes(fieldOf(e) ?? '') ? reasonText(e) : undefined);

/** Отказ, которому среди `shown` полей места нет: он идёт общей строкой. */
export const elsewhere = (e: unknown, shown: string[]) => !!e && !shown.includes(fieldOf(e) ?? '');
