// Ручной поиск сервера и переход на найденный. Поля — по rust/crates/awgm-mod-freevpn.
import { apiFor } from '$lib/api/core';
import type { AwgParams } from './api';

const api = apiFor('freevpn');

export interface Hit {
	endpoint: string;
	handshakeMs: number;
	pingMs: number;
	colo: string;
	warp: string;
	tgOk: boolean;
}

/** Последний ручной поиск; запуски различают по `runId`. */
export interface ScanStatus {
	runId: number;
	running: boolean;
	stage: 'idle' | 'preparing' | 'scanning' | 'masking' | 'done' | 'cancelled' | 'failed';
	hits: Hit[];
	errorCode?: string;
}

export interface ScanStart {
	filters: { protocol: 'awg'; excludeColos: string[]; adaptive: boolean };
	maxHits: number;
	/** Нет — маскировка из настроек. */
	overrideAwg?: AwgParams;
}

export const startScan = (req: ScanStart): Promise<ScanStatus> => api.post('/scan/start', req);

export async function stopScan(runId: number): Promise<void> {
	await api.post('/scan/stop', { runId });
}

/** Меняется только сервер: маскировка, ключ и маршруты остаются. */
export async function switchServer(targetId: string, endpoint: string, colo: string): Promise<void> {
	await api.post('/apply', { action: 'swap', targetId, endpoint, colo });
}
