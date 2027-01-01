// Обновление самой панели: что вышло, проверка и канал (package.md B26–B28).
import { coreFetch } from './core';

export type UpdateChannel = 'stable' | 'beta';

/** Идущая установка; у шага без меры `done` и `total` — 0. Тот же объект шлёт поток `update:progress`. */
export interface CoreOperation {
	version: string;
	step: 'download' | 'verify' | 'install';
	done: number;
	total: number;
}

/** Итог прежней установки. */
export interface CoreResult {
	version: string;
	ok: boolean;
	at: number;
	/** `download` — до установки, ничего не менялось. */
	stage: 'download' | 'install';
	code?: string;
	message?: string;
	hint?: 'dns' | 'space' | 'lock';
	opkgCode?: number;
	errors?: string[];
}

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
	operation?: CoreOperation;
	lastResult?: CoreResult;
	/** Новая версия установилась не до конца. */
	incomplete?: true;
}

export const getUpdate = () => coreFetch<CoreUpdate>('/api/update');
/** Проверку не ждёт: итог придёт инвалидацией `update`. */
export const checkUpdate = () => coreFetch<void>('/api/update/check', { method: 'POST' });
/** 202 — загрузка началась. До ответа ядро заново проверяет репозиторий: это десятки секунд. */
export const installUpdate = (version: string) => coreFetch<void>('/api/update/install', { method: 'POST', body: { version } });
/** Раздел — целиком, оба поля; `channel: null` — адрес в `awgm.conf` не менять. */
export const putUpdateSettings = (body: Pick<CoreUpdate, 'channel' | 'via'>) =>
	coreFetch<void>('/api/settings/updates', { method: 'PUT', body });
