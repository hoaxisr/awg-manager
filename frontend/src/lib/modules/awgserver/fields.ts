// Отказ у своего поля (`$lib/utils/fieldError`): куда поставить его текст.
import { reasonText } from '$lib/utils/failure';
import { fieldOf } from '$lib/utils/fieldError';

export { fieldOf };

/** Текст отказа, если он об одном из `fields`. */
export const errorAt = (e: unknown, ...fields: string[]) => (fields.includes(fieldOf(e) ?? '') ? reasonText(e) : undefined);

/** Отказ, которому среди `shown` полей места нет: он идёт общей строкой. */
export const elsewhere = (e: unknown, shown: string[]) => !!e && !shown.includes(fieldOf(e) ?? '');
