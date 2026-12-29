// Что браузер помнит между открытиями окон способов.
import { createPersistedStore } from '$lib/stores/persisted';

/** Читается при создании: вызывать там, где значение нужно. */
export const remembered = <T>(key: string, fallback: T) =>
	createPersistedStore<T>(`firc.${key}`, {
		defaultValue: fallback,
		serialize: (value) => JSON.stringify(value),
		deserialize: (raw) => JSON.parse(raw) as T,
	});
