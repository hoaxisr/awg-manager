// Связь с ядром (panel.md B30, B31). Пишет $lib/api/events; `restarting` ставит раздел «Работа панели».
import { writable } from 'svelte/store';

/** `down` — поток событий прерван; до первого подключения связь считается живой. */
export const link = writable<'up' | 'down'>('up');

/** Перезапуск, о котором просили: обрыв ожидаем. Снимает новое открытие потока. */
export const restarting = writable(false);

/** Оболочка и ядро разных версий, и перезагрузка страницы это не исправила. */
export const mismatch = writable<{ shell: string; core: string } | null>(null);
