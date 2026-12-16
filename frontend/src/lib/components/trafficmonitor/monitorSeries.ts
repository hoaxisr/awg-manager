import type { TrafficMonitorData } from '$lib/types';

export type MonitorMode = 'speed' | 'traffic';

/** Столбцы: в каждом — доля каждого туннеля (скорость в байт/с или объём в байтах). */
export function barSeries(d: TrafficMonitorData, mode: MonitorMode): { t: number; parts: { id: string; value: number }[] }[] {
	if (d.tunnels.length === 0) return [];
	const n = d.tunnels[0].buckets.length;
	return d.tunnels[0].buckets.map((b, i) => {
		const div = mode === 'speed' ? (i === n - 1 ? lastSpan(d) : d.stepSec) : 1;
		return { t: b.t, parts: d.tunnels.map((tn) => ({ id: tn.id, value: (tn.buckets[i].rx + tn.buckets[i].tx) / div })) };
	});
}

/** Прошедшая часть последнего (ещё идущего) интервала, с: от 1 до stepSec. */
function lastSpan(d: TrafficMonitorData): number {
	const last = d.tunnels[0]?.buckets.at(-1);
	return last ? Math.min(d.stepSec, Math.max(1, d.now - last.t)) : d.stepSec;
}

/** Средняя скорость туннеля за всё окно, байт/с; самые нагруженные — первыми. */
export function averages(d: TrafficMonitorData): { id: string; name: string; rx: number; tx: number }[] {
	return d.tunnels
		.map((tn) => {
			const span = Math.max(0, tn.buckets.length - 1) * d.stepSec + lastSpan(d);
			const sum = (k: 'rx' | 'tx') => tn.buckets.reduce((s, b) => s + b[k], 0) / span;
			return { id: tn.id, name: tn.name, rx: sum('rx'), tx: sum('tx') };
		})
		.sort((a, b) => b.rx + b.tx - (a.rx + a.tx));
}

// cyan нет: в тёмной палитре ndw-ui-kit всё семейство cyan — #ffffff.
const PALETTE = ['violet', 'brand', 'red', 'yellow', 'green'];

/** Цвет туннеля по его месту в ответе — одинаковый в столбцах, кольце и списке. */
export function tunnelColor(index: number): string {
	return `var(--ndwu-color-${PALETTE[index % PALETTE.length]}-50)`;
}
