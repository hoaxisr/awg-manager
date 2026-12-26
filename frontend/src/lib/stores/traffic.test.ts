import { afterEach, describe, expect, it, vi } from 'vitest';
import { fakeStream } from './fakeStream';

const get = vi.fn();
vi.mock('$lib/api/events', async () => (await import('./fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getTraffic: (p: string) => get(p) }));

import { traffic, watchTraffic } from './traffic.svelte';

/** Ответ или событие: интервалы туннеля `a` с `start`. */
const out = (start: number, rx: number[]) => ({ step: 10, start, tunnels: { a: { rx, tx: rx, rxTotal: 1, txTotal: 1 } } });
const rx = () => traffic.data!.tunnels.a.rx;
let stop: () => void;

async function watch(first: unknown) {
	get.mockReset().mockResolvedValue(first);
	stop = watchTraffic();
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
		await watch({ step: 10, start: 0, tunnels: {} });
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
