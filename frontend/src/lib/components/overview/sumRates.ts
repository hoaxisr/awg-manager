type Series = { rx: number[]; tx: number[] };

// Суммарный ряд по туннелям, выровненный по правому краю (последняя точка —
// «сейчас» у всех). Недостающие слева точки — 0.
export function sumRates(series: Series[]): Series {
	const add = (key: 'rx' | 'tx'): number[] => {
		const len = Math.max(0, ...series.map((s) => s[key].length));
		const out: number[] = new Array(len).fill(0);
		for (const s of series) {
			const off = len - s[key].length;
			s[key].forEach((v, i) => (out[off + i] += v));
		}
		return out;
	};
	return { rx: add('rx'), tx: add('tx') };
}
