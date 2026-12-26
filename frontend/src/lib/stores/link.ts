// Связь с ядром (panel.md B30, B31). Пишет только $lib/api/events.
import { writable } from 'svelte/store';

/** `down` — поток событий прерван; до первого подключения связь считается живой. */
export const link = writable<'up' | 'down'>('up');

/** Оболочка и ядро разных версий, и перезагрузка страницы это не исправила. */
export const mismatch = writable<{ shell: string; core: string } | null>(null);
