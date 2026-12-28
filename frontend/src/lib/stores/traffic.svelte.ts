// История трафика туннелей за час: ручка при показе и после переподключения, поток `traffic`
// дописывает завершившиеся интервалы по их времени.
import { onStream } from '$lib/api/events';
import { getTraffic, type TrafficOut, type TrafficSeries } from '$lib/api/system';
import { Loaded } from '$lib/utils/loaded.svelte';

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
	return { step, start, tunnels };
}

/** События, пришедшие за время чтения: в его ответе их может не быть. */
let late: TrafficOut[] = [];

export const traffic = new Loaded<TrafficOut>(async () => {
	late = [];
	const read = await getTraffic('1h');
	return late.reduce(merge, read);
});

/** Читать, пока карточка на экране. Возвращает отписку. */
export function watchTraffic(): () => void {
	const offs = [
		onStream('traffic', (data) => {
			const event = data as TrafficOut;
			late.push(event);
			if (late.length > WINDOW) late.shift();
			// Не `set`: тот отменил бы идущее чтение, а в событии только хвост.
			if (traffic.data) traffic.data = merge(traffic.data, event);
		}),
		onStream('connected', () => void traffic.reload()),
	];
	void traffic.reload();
	return () => offs.forEach((off) => off());
}

const series = (data: TrafficOut | null, ids: string[]): TrafficSeries[] => ids.flatMap((id) => data?.tunnels[id] ?? []);

export const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);

/** Суммарные ряды скоростей, байт/с. */
export function total(data: TrafficOut | null, ids: string[]): { rx: number[]; tx: number[] } {
	const list = series(data, ids);
	const row = (key: 'rx' | 'tx') => (list[0]?.[key] ?? []).map((_, i) => sum(list.map((s) => s[key][i])) / data!.step);
	return { rx: row('rx'), tx: row('tx') };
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
