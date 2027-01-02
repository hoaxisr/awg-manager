import type { L10n } from '$lib/api/coreModules';
import { locale } from './locale.svelte';

/** Текст модуля: строка — как есть, `{ru,en}` — на языке панели. */
export const localText = (t: string | L10n): string => (typeof t === 'string' ? t : t[locale.current]);
