import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('$lib/api/client', () => ({ api: {} }));

import { clearTraffic, feedTraffic, getTotalTrafficBytes, getTotalTrafficRates, getTotalTrafficSpanSec } from './traffic';

// n точек по 10 с с постоянной скоростью rate байт/с.
function feed(id: string, n: number, rate: number) {
	let t = Date.now();
	let bytes = 0;
	for (let i = 0; i <= n; i++) {
		vi.setSystemTime(t);
		feedTraffic(id, bytes, bytes);
		t += 10_000;
		bytes += rate * 10;
	}
}

afterEach(() => {
	clearTraffic('a');
	clearTraffic('b');
	vi.useRealTimers();
});

describe('getTotalTrafficRates', () => {
	it('складывает сырые ряды по хвосту, потом прореживает: недавний туннель — только в конце окна', () => {
		vi.useFakeTimers();
		feed('a', 120, 1); // 20 минут
		feed('b', 20, 10); // последние 200 секунд
		const { rx } = getTotalTrafficRates(['a', 'b']);
		expect(rx).toHaveLength(60);
		expect(rx.slice(0, 50).every((v) => v === 1)).toBe(true);
		expect(rx.slice(50).every((v) => v === 11)).toBe(true);
	});

	it('нет туннелей — пустые ряды', () => {
		expect(getTotalTrafficRates([])).toEqual({ rx: [], tx: [] });
	});
});

describe('getTotalTrafficBytes', () => {
	it('суммирует последние счётчики двух туннелей', () => {
		vi.useFakeTimers();
		feedTraffic('a', 100, 10);
		feedTraffic('a', 300, 30);
		feedTraffic('b', 1000, 100);
		expect(getTotalTrafficBytes(['a', 'b', 'нет'])).toEqual({ rx: 1300, tx: 130 });
	});
});

describe('getTotalTrafficSpanSec', () => {
	it.each([[30, 300], [90, 900], [360, 3600], [500, 3600]])('%i сырых точек -> %i с', (n, sec) => {
		vi.useFakeTimers();
		feed('a', n, 1);
		expect(getTotalTrafficSpanSec(['a'])).toBe(sec);
	});
});
