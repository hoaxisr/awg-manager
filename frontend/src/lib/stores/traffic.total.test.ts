import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('$lib/api/client', () => ({ api: {} }));

import { clearTraffic, feedTraffic, getCurrentTrafficRate, getTotalCurrentRate, getTotalTrafficBytes, getTotalTrafficRates, getTotalTrafficSpanSec, getTrafficRates } from './traffic';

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

describe('getCurrentTrafficRate', () => {
	it('последняя сырая точка, а не максимум минуты из ряда графика', () => {
		vi.useFakeTimers();
		feed('a', 360, 100);
		vi.setSystemTime(Date.now() + 10_000);
		feedTraffic('a', 36_000 * 10, 36_000 * 10); // за последние 10 с не прошло ничего
		expect(getCurrentTrafficRate('a')).toEqual({ rx: 0, tx: 0 });
		expect(getTrafficRates('a').rx.at(-1)).toBe(100);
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

	it('без SSE-счётчиков берёт начальные значения, при их появлении — SSE', () => {
		vi.useFakeTimers();
		const initial = { a: { rx: 500, tx: 50 }, b: { rx: 7, tx: 8 } };
		expect(getTotalTrafficBytes(['a', 'b'], initial)).toEqual({ rx: 507, tx: 58 });
		feedTraffic('a', 100, 10);
		expect(getTotalTrafficBytes(['a', 'b'], initial)).toEqual({ rx: 107, tx: 18 });
	});
});

describe('getTotalTrafficSpanSec', () => {
	it.each([[30, 300], [90, 900], [360, 3600], [500, 3600]])('%i сырых точек -> %i с', (n, sec) => {
		vi.useFakeTimers();
		feed('a', n, 1);
		expect(getTotalTrafficSpanSec(['a'])).toBe(sec);
	});
});

// Пик в начале, ноль в конце: n точек по 10 с.
function feedPeakThenIdle(id: string, n: number, peak: number) {
	let t = Date.now();
	let bytes = 0;
	for (let i = 0; i <= n; i++) {
		vi.setSystemTime(t);
		feedTraffic(id, bytes, bytes);
		t += 10_000;
		if (i < 3) bytes += peak * 10;
	}
}

describe('getCurrentTrafficRate', () => {
	it('120 сырых точек, пик в начале и ноль в конце — текущая 0 (не максимум прореженного окна)', () => {
		vi.useFakeTimers();
		feedPeakThenIdle('a', 120, 1000);
		expect(getCurrentTrafficRate('a')).toEqual({ rx: 0, tx: 0 });
	});

	it('нет данных — нули; сумма по туннелям', () => {
		vi.useFakeTimers();
		expect(getCurrentTrafficRate('нет')).toEqual({ rx: 0, tx: 0 });
		feed('a', 5, 3);
		feed('b', 5, 4);
		expect(getTotalCurrentRate(['a', 'b', 'нет'])).toEqual({ rx: 7, tx: 7 });
	});
});
