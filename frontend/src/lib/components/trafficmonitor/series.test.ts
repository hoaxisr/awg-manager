import { describe, expect, it } from 'vitest';
import type { TrafficOut } from '$lib/api/system';
import { byVolume, format, measure, scaleTop, view } from './series';

const row = (rx: number[], tx = rx.map(() => 0)) => ({ rx, tx, rxTotal: 0, txTotal: 0 });
const named = (...ids: string[]) => ids.map((id) => ({ id, name: `имя ${id}` }));
const out = (start: number, step: number, tunnels: TrafficOut['tunnels']): TrafficOut => ({ start, step, tunnels, proxies: [] });

describe('view', () => {
	it('bars break at even times: only the outer ones are short', () => {
		// 50…80 — хвост минуты, 60…120 — целая, 120…130 — начавшаяся.
		const { bars, span } = view(out(50, 10, { a: row([1, 2, 3, 4, 5, 6, 7, 8]) }), named('a'), 60);
		expect(bars.map((b) => [b.from, b.to, b.parts])).toEqual([
			[50, 60, [1]],
			[60, 120, [2 + 3 + 4 + 5 + 6 + 7]],
			[120, 130, [8]],
		]);
		expect(span).toBe(80);
	});

	it('download and upload add up in a bar and stay apart in a line', () => {
		const v = view(out(0, 10, { a: row([1, 2], [10, 20]), b: row([5, 0]) }), named('b', 'a'), 10);
		expect(v.bars.map((b) => b.parts)).toEqual([
			[5, 11],
			[0, 22],
		]);
		expect(v.lines.map((l) => [l.name, l.rx, l.tx])).toEqual([
			['имя b', 5, 0],
			['имя a', 3, 30],
		]);
	});

	it('a tunnel the core has no history for is there, with zeros; a deleted one is not', () => {
		const v = view(out(0, 10, { a: row([1]), gone: row([9]) }), named('a', 'new'), 10);
		expect(v.lines.map((l) => [l.id, l.rx])).toEqual([
			['a', 1],
			['new', 0],
		]);
		expect(v.bars[0].parts).toEqual([1, 0]);
	});

	it('five tunnels keep their colors; of six the smallest two become the rest', () => {
		const ids = ['a', 'b', 'c', 'd', 'e', 'f', 'g'];
		const volumes = [10, 1, 30, 40, 2, 60, 70];
		const of = (n: number) =>
			view(out(0, 10, Object.fromEntries(ids.slice(0, n).map((id, i) => [id, row([volumes[i]], [1])]))), named(...ids.slice(0, n)), 10);
		expect(of(5).lines.map((l) => [l.id, l.color])).toEqual(ids.slice(0, 5).map((id, i) => [id, `var(--traffic-${i})`]));
		const seven = of(7);
		expect(seven.lines.map((l) => [l.id, l.rest, l.rx, l.tx, l.color])).toEqual([
			['a', undefined, 10, 1, 'var(--traffic-0)'],
			['c', undefined, 30, 1, 'var(--traffic-1)'],
			['d', undefined, 40, 1, 'var(--traffic-2)'],
			['f', undefined, 60, 1, 'var(--traffic-3)'],
			['g', undefined, 70, 1, 'var(--traffic-4)'],
			['', 2, 3, 2, 'var(--traffic-rest)'],
		]);
		expect(seven.bars[0].parts).toEqual([11, 31, 41, 61, 71, 5]);
	});

	it('a proxy inside a tunnel has no column of its own, only a line under its host', () => {
		const v = view(out(0, 10, { a: row([10], [1]), p: row([4], [2]), q: row([3]) }), [...named('a'), { id: 'p', name: 'Кино', through: 'a' }, { id: 'q', name: 'США', through: 'нет', proxy: true }], 10);
		expect(v.lines.map((l) => [l.id, l.proxy, l.inside?.map((i) => [i.id, i.rx, i.tx])])).toEqual([
			['a', undefined, [['p', 4, 2]]],
			['q', true, []],
		]);
		expect(v.bars[0].parts).toEqual([11, 3]);
	});

	it('a host that went to the rest takes its inner lines away', () => {
		const ids = ['a', 'b', 'c', 'd', 'e', 'f'];
		const data = Object.fromEntries(ids.map((id, i) => [id, row([10 - i])]));
		const v = view(out(0, 10, { ...data, p: row([9]) }), [...named(...ids), { id: 'p', name: 'p', through: 'f' }], 10);
		expect(v.lines.map((l) => [l.rest, l.inside?.length])).toEqual([[undefined, 0], [undefined, 0], [undefined, 0], [undefined, 0], [undefined, 0], [1, undefined]]);
	});

	it('no history yet: lines without bars', () => {
		const v = view(out(0, 10, {}), named('a'), 60);
		expect([v.bars, v.span, v.lines.length]).toEqual([[], 0, 1]);
	});
});

it('byVolume puts the rest last, however big', () => {
	const line = (id: string, rx: number, rest?: number) => ({ id, name: id, rx, tx: 0, rest, color: '' });
	expect(byVolume([line('a', 1), line('', 99, 3), line('b', 5)]).map((l) => l.id)).toEqual(['b', 'a', '']);
});

it('measure: speed is per second, volume is as is, nothing over no time is zero', () => {
	expect([measure('speed', 600, 60), measure('volume', 600, 60), measure('speed', 0, 0)]).toEqual([10, 600, 0]);
});

describe('шкала', () => {
	const MB = 1024 ** 2;
	it.each([
		['volume', 0, '1 КБ', '0,75 КБ'],
		['volume', 3 * MB, '4 МБ', '3 МБ'],
		['volume', 4 * MB, '4 МБ', '3 МБ'],
		['volume', 500 * MB, '1 ГБ', '0,75 ГБ'],
		['volume', 1024 * MB, '1 ГБ', '0,75 ГБ'],
		['speed', 0, '1 Кбит/с', '0,75 Кбит/с'],
		['speed', 125_000, '1 Мбит/с', '0,75 Мбит/с'],
		['speed', 126_000, '2 Мбит/с', '1,5 Мбит/с'],
		['speed', 60e6, '1 Гбит/с', '0,75 Гбит/с'],
	] as const)('%s, пик %d → %s', (mode, peak, top, tick) => {
		const max = scaleTop(mode, peak);
		expect(max).toBeGreaterThanOrEqual(peak);
		// Подписи — в одной единице, иначе ось читается вразнобой.
		expect([format(mode, max, 2, max), format(mode, max * 0.75, 2, max)]).toEqual([top, tick]);
	});
});
