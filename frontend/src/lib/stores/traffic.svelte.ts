// История трафика туннелей и прокси за час: ручка при показе и после переподключения, поток `traffic`
// дописывает завершившиеся интервалы по их времени.
import { getTraffic, type TrafficOut, type TrafficSeries } from '$lib/api/system';
import type { WanRef } from '$lib/api/tunnels';
import { Tailed } from './tailed.svelte';

/** Интервалов в окне: час по 10 с. */
const WINDOW = 360;

const length = (t: TrafficOut) => Object.values(t.tunnels)[0]?.rx.length ?? 0;
/** Конец последнего интервала, Unix. */
export const endOf = (t: TrafficOut) => t.start + length(t) * t.step;

/** Окно с дописанными интервалами `add`: тот же интервал заменяется, пропуск — нули. */
export function merge(old: TrafficOut, add: TrafficOut): TrafficOut {
	const { step } = add;
	// Пустая история (до первого чтения ядра `start` — ноль) и часы, ушедшие назад, окна не задают.
	const keep = length(old) > 0 && add.start >= old.start;
	const end = Math.max(keep ? endOf(old) : 0, endOf(add));
	const start = Math.max(end - WINDOW * step, keep ? old.start : add.start);
	const tunnels: TrafficOut['tunnels'] = {};
	// Набор туннелей — из свежего ответа: удалённый ядро забыло.
	for (const [id, series] of Object.entries(add.tunnels)) {
		const row = (key: 'rx' | 'tx') =>
			Array.from({ length: (end - start) / step }, (_, i) => {
				const at = start + i * step;
				return series[key][(at - add.start) / step] ?? old.tunnels[id]?.[key][(at - old.start) / step] ?? 0;
			});
		tunnels[id] = { ...series, rx: row('rx'), tx: row('tx') };
	}
	return { step, start, tunnels, proxies: add.proxies };
}

export const traffic = new Tailed<TrafficOut, TrafficOut>('traffic', () => getTraffic('1h'), merge);

const series = (data: TrafficOut | null, ids: string[]): TrafficSeries[] => ids.flatMap((id) => data?.tunnels[id] ?? []);

export const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);

/** Суммарные ряды скоростей, байт/с. */
export function total(data: TrafficOut | null, ids: string[]): { rx: number[]; tx: number[] } {
	const list = series(data, ids);
	const row = (key: 'rx' | 'tx') => (list[0]?.[key] ?? []).map((_, i) => sum(list.map((s) => s[key][i])) / data!.step);
	return { rx: row('rx'), tx: row('tx') };
}

/** Точек на графике скорости. */
const POINTS = 120;

/** Ряд для графика: не больше точек, чем различимо; пик сохраняется. */
export function peaks(values: number[]): number[] {
	if (values.length <= POINTS) return values;
	const size = values.length / POINTS;
	return Array.from({ length: POINTS }, (_, i) => Math.max(...values.slice(Math.floor(i * size), Math.floor((i + 1) * size))));
}

/** Скорость за последний завершившийся интервал, байт/с. */
export function current(data: TrafficOut | null, ids: string[]): { rx: number; tx: number } {
	const rates = total(data, ids);
	return { rx: rates.rx.at(-1) ?? 0, tx: rates.tx.at(-1) ?? 0 };
}

/** Принято и отдано по счётчикам интерфейсов, байты. */
export function counters(data: TrafficOut | null, ids: string[]): { rx: number; tx: number } {
	const list = series(data, ids);
	return { rx: sum(list.map((s) => s.rxTotal)), tx: sum(list.map((s) => s.txTotal)) };
}

/** Строка туннеля: вышедший через другой туннель посчитан и в нём. У туннелей компонентов `wan` нет. */
export const tunnelRow = ({ id, name, wan }: { id: string; name: string; wan?: WanRef }) => ({
	id,
	name,
	through: typeof wan === 'object' && 'tunnel' in wan ? wan.tunnel : undefined,
});

/** `folded` — вышедшие через другую строку: их байты уже в ней; `host` — последняя в цепочке. `lines` — остальные. */
export function split<T extends { id: string; through?: string }>(rows: T[]): { lines: T[]; folded: { row: T; host: T }[] } {
	const byId = new Map(rows.map((r) => [r.id, r]));
	const up = (r: T) => (r.through === undefined ? undefined : byId.get(r.through));
	const folded = rows.flatMap((row) => {
		let host = up(row);
		if (!host) return [];
		// `seen` — чтобы круг, которого быть не должно, не повесил страницу.
		for (const seen = new Set<T>(); up(host) && !seen.has(host); host = up(host)!) seen.add(host);
		return [{ row, host }];
	});
	return { lines: rows.filter((r) => !up(r)), folded };
}
