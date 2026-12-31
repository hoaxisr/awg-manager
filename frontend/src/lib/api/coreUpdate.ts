// Обновление самой панели: что вышло, проверка и канал (package.md B26–B28).
import { coreFetch } from './core';

export type UpdateChannel = 'stable' | 'beta';

export interface CoreUpdate {
	current: string;
	/** `null` — в `awgm.conf` свой адрес. */
	channel: UpdateChannel | null;
	/** Туннель загрузок; `null` — напрямую. */
	via: string | null;
	/** Почему через `via` загрузки сейчас не идут. */
	viaDown?: string;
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
/** Раздел — целиком, оба поля; `channel: null` — адрес в `awgm.conf` не менять. */
export const putUpdateSettings = (body: Pick<CoreUpdate, 'channel' | 'via'>) =>
	coreFetch<void>('/api/settings/updates', { method: 'PUT', body });
