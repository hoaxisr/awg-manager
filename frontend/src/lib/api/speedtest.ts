// Замер скорости туннеля: тела — rust/crates/awgm-core/src/tunnel/speed.rs.
import { coreFetch } from '$lib/api/core';
import type { TunnelOwner } from '$lib/api/tunnels';

export type Direction = 'download' | 'upload';

export interface SpeedServer {
	host: string;
	port: number;
	/** Конец диапазона портов сервера: занят один — пробуют следующий. Ядру не уходит. */
	last?: number;
}

/** Идущий замер; до первой секунды `second` и `mbps` нет. */
interface SpeedProgress {
	id: string;
	direction: Direction;
	second?: number;
	mbps?: number;
	done?: never;
}

/** Конец замера: одно поле из трёх. */
export interface SpeedEnd {
	mbps?: number;
	error?: string;
	/** С `error`: сервер занят другим замером. */
	busy?: true;
	cancelled?: true;
}

/** Событие потока `speedtest`. */
export type SpeedEvent = SpeedProgress | ({ id: string; direction: Direction; done: true } & SpeedEnd);

/** `available` — на роутере есть `iperf3`. */
export const getSpeedtest = () => coreFetch<{ available: boolean; running?: SpeedProgress }>('/api/speedtest');
/** Итога не ждёт: он придёт потоком. */
export const startSpeedtest = (id: string, server: SpeedServer, direction: Direction, owner: TunnelOwner = 'tunnels') =>
	coreFetch<void>(`/api/${owner}/${encodeURIComponent(id)}/test/speed`, { method: 'POST', body: { ...server, direction } });
/** Ответ — когда замер уже прерван. */
export const cancelSpeedtest = () => coreFetch<void>('/api/speedtest', { method: 'DELETE' });
