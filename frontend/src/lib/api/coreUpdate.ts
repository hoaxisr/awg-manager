// Обновление самой панели: что вышло, проверка и канал (package.md B26–B28).
import { coreFetch } from './core';

export type UpdateChannel = 'stable' | 'beta';

export interface CoreUpdate {
	current: string;
	/** `null` — в `awgm.conf` свой адрес. */
	channel: UpdateChannel | null;
	checking: boolean;
	/** Секунды по часам роутера; нет — проверки ещё не было. */
	checkedAt?: number;
	/** Только новее `current`. */
	latest?: { version: string; size: number };
	/** В индексе канала пакета нет. */
	absent?: true;
	checkError?: { code: 'download_failed' | 'bad_index'; message: string };
}

export const getUpdate = () => coreFetch<CoreUpdate>('/api/update');
/** Проверку не ждёт: итог придёт инвалидацией `update`. */
export const checkUpdate = () => coreFetch<void>('/api/update/check', { method: 'POST' });
export const putUpdateSettings = (body: { channel: UpdateChannel }) =>
	coreFetch<void>('/api/settings/updates', { method: 'PUT', body });
