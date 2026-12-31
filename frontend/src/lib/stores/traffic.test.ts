import { afterEach, describe, expect, it, vi } from 'vitest';
import { fakeStream } from './fakeStream';

const get = vi.fn();
vi.mock('$lib/api/events', async () => (await import('./fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getTraffic: (p: string) => get(p) }));

import { split, traffic } from './traffic.svelte';

/** Ответ или событие: интервалы туннеля `a` с `start`. */
const out = (start: number, rx: number[]) => ({ step: 10, start, tunnels: { a: { rx, tx: rx, rxTotal: 1, txTotal: 1 } }, proxies: [] });
const rx = () => traffic.data!.tunnels.a.rx;
let stop: () => void;

async function watch(first: unknown) {
	get.mockReset().mockResolvedValue(first);
	stop = traffic.watch();
	await vi.waitFor(() => expect(traffic.data).toEqual(first));
}

afterEach(() => stop());

describe('traffic', () => {
	// Мутации: дописывать вслепую; склеивать пропуск.
	it('дописывает без дублей, пропуск — нули', async () => {
		await watch(out(1000, [1, 2]));
		expect(get).toHaveBeenCalledWith('1h');
		fakeStream.emit('traffic', out(1020, [3]));
		fakeStream.emit('traffic', out(1020, [4]));
		expect(rx()).toEqual([1, 2, 4]);
		fakeStream.emit('traffic', out(1060, [5]));
		expect(rx()).toEqual([1, 2, 4, 0, 0, 0, 5]);
		expect(traffic.data!.start).toBe(1000);
	});

	// Мутация: список прокси из старого окна.
	it('список прокси — из свежего ответа', async () => {
		await watch(out(1000, [1]));
		const proxies = [{ id: 'firc:nl', name: 'NL', href: '/engine/firc/proxy' }];
		fakeStream.emit('traffic', { ...out(1010, [2]), proxies });
		expect(traffic.data!.proxies).toEqual(proxies);
	});

	// Мутации: каждый смотрящий подписывается заново; первая отписка гасит поток всем.
	it('двое смотрящих — одно чтение; поток идёт, пока смотрит хоть один', async () => {
		await watch(out(1000, [1]));
		const second = traffic.watch();
		expect(get).toHaveBeenCalledTimes(1);
		second();
		second();
		fakeStream.emit('traffic', out(1010, [2]));
		expect(rx()).toEqual([1, 2]);
		stop();
		expect(fakeStream.size()).toBe(0);
	});

	// Мутация: без окна.
	it('окно — 360 интервалов', async () => {
		await watch(out(1000, Array(360).fill(1)));
		fakeStream.emit('traffic', out(4600, [2]));
		expect(rx()).toHaveLength(360);
		expect(rx().at(-1)).toBe(2);
		expect(traffic.data!.start).toBe(1010);
	});

	// Мутация: окно от `start` пустого ответа — массив на сотни миллионов.
	it('пустая история ядра и новый туннель', async () => {
		await watch({ step: 10, start: 0, tunnels: {}, proxies: [] });
		fakeStream.emit('traffic', out(1_800_000_000, [2]));
		expect(rx()).toEqual([2]);
		expect(traffic.data!.start).toBe(1_800_000_000);
	});

	// Мутация: событие во время чтения теряется.
	it('событие, пришедшее за время чтения, не пропадает', async () => {
		await watch(out(1000, [1]));
		let answer!: (v: unknown) => void;
		get.mockReturnValue(new Promise((r) => (answer = r)));
		fakeStream.emit('connected', {});
		fakeStream.emit('traffic', out(1010, [2]));
		// Ответ отличим от прежнего окна: ждать, пока применится именно он.
		answer(out(990, [9, 1]));
		await vi.waitFor(() => expect(traffic.data!.start).toBe(990));
		expect(rx()).toEqual([9, 1, 2]);
	});
});

// Мутации: прятать всякий `through`; прятать под тем, кто сам внутри другого.
// Мутации: хозяин — ближайший, а не последний; круг не обрывать.
it('split прячет тех, чей хозяин есть; хозяин — последний в цепочке', () => {
	const rows = [{ id: 't' }, { id: 'p', through: 't' }, { id: 'lost', through: 'нет' }, { id: 'deep', through: 'p' }];
	const { lines, folded } = split(rows);
	expect([lines.map((r) => r.id), folded.map((f) => [f.row.id, f.host.id])]).toEqual([['t', 'lost'], [['p', 't'], ['deep', 't']]]);
	expect(split([{ id: 'a', through: 'b' }, { id: 'b', through: 'a' }]).lines).toEqual([]);
});
