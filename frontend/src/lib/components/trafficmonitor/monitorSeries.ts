import type { TrafficMonitorData } from '$lib/types';

export type MonitorMode = 'speed' | 'traffic';

/** Столбцы: в каждом — доля каждого туннеля (скорость в байт/с или объём в байтах). */
export function barSeries(d: TrafficMonitorData, mode: MonitorMode): { t: number; parts: { id: string; value: number }[] }[] {
	if (d.tunnels.length === 0) return [];
	const div = mode === 'speed' ? d.stepSec : 1;
	return d.tunnels[0].buckets.map((b, i) => ({
		t: b.t,
		parts: d.tunnels.map((tn) => ({ id: tn.id, value: (tn.buckets[i].rx + tn.buckets[i].tx) / div })),
	}));
}

/** Средняя скорость туннеля за всё окно, байт/с; самые нагруженные — первыми. */
export function averages(d: TrafficMonitorData): { id: string; name: string; rx: number; tx: number }[] {
	return d.tunnels
		.map((tn) => {
			const span = tn.buckets.length * d.stepSec || 1;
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
