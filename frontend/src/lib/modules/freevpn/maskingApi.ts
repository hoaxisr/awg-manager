// Маскировка подключения и её подбор. Поля — по rust/crates/awgm-mod-freevpn.
import { apiFor } from '$lib/api/core';
import type { AwgParams } from './api';

const api = apiFor('freevpn');

/** Поток хода подбора на шине панели (`manifest.json`, `streams`). */
export const FIND_JUNK_STREAM = 'freevpn.find_junk';

export interface JunkAttempt {
	attempt: number;
	awg: AwgParams;
	working: number;
	total: number;
	/** Прервана: серверы проверены не все. */
	incomplete: boolean;
}

/** Последний подбор. В потоке список попыток может быть урезан — он только о ходе. */
export interface FindJunkStatus {
	runId: number;
	running: boolean;
	attempt: number;
	maxAttempts: number;
	/** На скольких серверах пробуют; до начала перебора нет. */
	sample?: number;
	attempts: JunkAttempt[];
	best: JunkAttempt | null;
	errorCode?: string;
}

/** Виды и числа пакетов подбирает модуль. */
export const startFindJunk = (): Promise<FindJunkStatus> => api.post('/find-junk/start', { i1Profile: 'auto' });

export async function stopFindJunk(runId: number): Promise<void> {
	await api.post('/find-junk/stop', { runId });
}

/** Туннелю и новым подключениям. */
export async function saveMasking(tunnelId: string, source: { awg: AwgParams } | { runId: number; attempt: number }): Promise<void> {
	await api.post('/masking', { tunnelId, ...source });
}
