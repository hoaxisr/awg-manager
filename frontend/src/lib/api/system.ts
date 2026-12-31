// Данные «Системы» и трафика туннелей: тела — rust/crates/awgm-core/src/{sys/stats.rs,tunnel/traffic.rs}.
// Они же приходят потоками `system.stats` и `traffic`. Сведения о системе — `system()` в tunnels.ts.
import { coreFetch } from '$lib/api/core';

/** Чего не прочитали, того в теле нет. */
export interface SystemStats {
	cpuPercent?: number;
	memTotalKb?: number;
	memAvailableKb?: number;
	/** Панель: оба процесса ядра. */
	rssKb?: number;
	/** Панель и компоненты. */
	totalKb?: number;
	/** Запущенные компоненты: вся группа процессов каждого. */
	modules: { name: string; rssKb?: number }[];
	uptimeSec?: number;
	coreUptimeSec: number;
	cpuTempC?: number;
	wifi24TempC?: number;
	wifi5TempC?: number;
	history: { cpu: number[]; memUsedKb: number[]; totalKb: number[] };
}

/** Байты за интервал и счётчики туннеля. */
export interface TrafficSeries {
	rx: number[];
	tx: number[];
	rxTotal: number;
	txTotal: number;
}

/** Прокси компонента; его ряд — в `tunnels` под тем же `id` (`<модуль>:<id>`). */
export interface TrafficProxy {
	id: string;
	name: string;
	href: string;
	/** Ряд, через который прокси выходит сам: этот трафик в его счётчиках уже есть. */
	through?: string;
}

/** Завершённые интервалы по `step` секунд подряд с `start` (Unix). */
export interface TrafficOut {
	step: number;
	start: number;
	tunnels: Record<string, TrafficSeries>;
	proxies: TrafficProxy[];
}

export type TrafficPeriod = '3m' | '1h' | '3h' | '24h';

/** Ответ приходит до остановки; конец перезапуска — новое открытие потока событий. */
export const restartPanel = () => coreFetch<void>('/api/system/restart', { method: 'POST' });
/** `null` — замера ещё не было. */
export const getSystemStats = () => coreFetch<SystemStats | null>('/api/system/stats');
export const getTraffic = (period: TrafficPeriod) => coreFetch<TrafficOut>(`/api/traffic?period=${period}`);
