// Расчёты «Монитора трафика»: столбцы графика, доли туннелей и шкала из ответа `GET /api/traffic`.
import type { TrafficOut, TrafficPeriod } from '$lib/api/system';
import { m } from '$lib/i18n';
import { endOf, split, sum } from '$lib/stores/traffic.svelte';
import { formatBitRate, formatBytes } from '$lib/utils/format';

export type Mode = 'speed' | 'volume';

/** Ширина столбца, секунды. */
export const BAR: Record<TrafficPeriod, number> = { '3m': 10, '1h': 60, '3h': 180, '24h': 900 };
/** Больше туннелей, чем цветов: остальные — одной частью. */
export const TOP = 5;

/** Туннель или прокси; `rest` — сколько туннелей в «Остальных». Объёмы — байты за весь период. */
export interface Line {
	id: string;
	name: string;
	/** Карточка туннеля; у «Остальных» нет. */
	href?: string;
	rest?: number;
	proxy?: boolean;
	/** Туннели и прокси, что выходят по этой линии: их байты в ней уже есть. */
	inside?: Inside[];
	color: string;
	rx: number;
	tx: number;
}

export type Inside = Pick<Line, 'id' | 'name' | 'href' | 'proxy' | 'rx' | 'tx'>;

/** Что просят показать: туннель или прокси (`through` — внутри чего он уже посчитан). */
export interface Source {
	id: string;
	name: string;
	href?: string;
	proxy?: boolean;
	through?: string;
}

export interface Bar {
	from: number;
	to: number;
	/** Приём и отдача вместе, байты; в порядке `lines`. */
	parts: number[];
}

export interface View {
	/** Секунд в периоде. */
	span: number;
	lines: Line[];
	bars: Bar[];
}


export function view(out: TrafficOut, sources: Source[], width: number): View {
	const end = endOf(out);
	const n = (end - out.start) / out.step;
	const zeros = new Array<number>(n).fill(0);
	// Туннель, который ещё не включали, ядро не отдаёт.
	const series = (id: string) => out.tunnels[id] ?? { rx: zeros, tx: zeros };
	const { lines: own, folded } = split(sources);
	const all = own.map(({ id, name, href, proxy }) => {
		const { rx, tx } = series(id);
		const inside = folded
			.filter((f) => f.host.id === id)
			.map(({ row: p }) => ({ id: p.id, name: p.name, href: p.href, proxy: p.proxy, rx: sum(series(p.id).rx), tx: sum(series(p.id).tx) }));
		return { id, name, href, proxy, inside, rx: sum(rx), tx: sum(tx), both: rx.map((v, i) => v + tx[i]) };
	});

	const top = new Set(all.length > TOP ? [...all].sort((a, b) => volume(b) - volume(a)).slice(0, TOP) : all);
	const rest = all.filter((t) => !top.has(t));
	const shown: (Omit<Line, 'color'> & { both: number[] })[] = all.filter((t) => top.has(t));
	if (rest.length)
		shown.push({
			id: '',
			name: '',
			rest: rest.length,
			rx: sum(rest.map((t) => t.rx)),
			tx: sum(rest.map((t) => t.tx)),
			both: zeros.map((_, i) => sum(rest.map((t) => t.both[i]))),
		});

	// Столбцы — по ровным границам времени: при обновлении прежние не меняются, неполные — только крайние.
	const bars: Bar[] = [];
	for (let i = 0; i < n; i++) {
		const at = out.start + i * out.step;
		let bar = bars.at(-1);
		if (!bar || at % width === 0) bars.push((bar = { from: at, to: at, parts: shown.map(() => 0) }));
		bar.to = at + out.step;
		shown.forEach((t, k) => (bar.parts[k] += t.both[i]));
	}
	const lines = shown.map(({ both: _, ...t }, i) => ({ ...t, color: `var(--traffic-${t.rest ? 'rest' : i})` }));
	return { span: end - out.start, lines, bars };
}

export const lineName = (t: Line) => (t.rest ? m.traffic_rest({ count: t.rest }) : t.name);

export const volume = (t: { rx: number; tx: number }) => t.rx + t.tx;

/** Байты за `sec` секунд в том, что показывают: скорость (байт/с) или объём. */
export const measure = (mode: Mode, bytes: number, sec: number) => (mode === 'speed' && sec > 0 ? bytes / sec : bytes);

/** `like` — единица измерения та же, что у него. */
export const format = (mode: Mode, value: number, digits = 1, like = value) =>
	(mode === 'speed' ? formatBitRate : formatBytes)(value, digits, like);

/** Верх шкалы: круглое число не меньше `peak`, четверти которого тоже круглые. */
export function scaleTop(mode: Mode, peak: number): number {
	const [unit, bits] = mode === 'speed' ? [1000, 8] : [1024, 1];
	const value = Math.max(peak * bits, unit);
	const pow = unit ** Math.floor(Math.log(value) / Math.log(unit));
	return ([1, 2, 4, 10, 20, 40, 100, 200, 400].find((s) => s * pow >= value) ?? unit) * (pow / bits);
}

/** Строки списка: по убыванию, «Остальные» — последними. */
export const byVolume = (lines: Line[]): Line[] =>
	[...lines].sort((a, b) => Number(!!a.rest) - Number(!!b.rest) || volume(b) - volume(a));
