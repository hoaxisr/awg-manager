// Журнал приложения: тела — rust/crates/awgm-core/src/journal.rs.
import { coreFetch } from '$lib/api/core';

export type LogLevel = 'E' | 'W' | 'I';

export interface LogEntry {
	/** С повтором не меняется. */
	id: number;
	/** Правка журнала, последней коснувшаяся записи. */
	rev: number;
	/** Секунды Unix: первое появление и последний повтор. */
	at: number;
	lastAt: number;
	count: number;
	level: LogLevel;
	/** `core` или имя модуля. */
	source: string;
	/** Подсистема ядра; у модулей её нет. */
	area?: string;
	text: string;
}

/** Журнал на правке `rev`, новые записи сверху. */
export interface Logs {
	rev: number;
	entries: LogEntry[];
}

/** Поток `log`: изменившееся с прошлого события, старое первым; `cleared` — прежнего больше нет. */
export interface LogsEvent extends Logs {
	cleared: boolean;
}

export const getLogs = () => coreFetch<Logs>('/api/logs');
export const clearLogs = () => coreFetch<void>('/api/logs', { method: 'DELETE' });
