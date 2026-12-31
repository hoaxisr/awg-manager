// Отказ у своего поля: модуль называет его в `details.field` — именем из тела запроса.
import { ApiError } from '$lib/api/core';

export const fieldOf = (e: unknown): string | undefined =>
	e instanceof ApiError && typeof e.details?.field === 'string' ? e.details.field : undefined;
