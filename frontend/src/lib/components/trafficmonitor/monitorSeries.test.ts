import { describe, expect, it } from 'vitest';
import type { TrafficMonitorData } from '$lib/types';
import { averages, barSeries, tunnelColor } from './monitorSeries';

const data: TrafficMonitorData = {
	period: '3m',
	stepSec: 10,
	now: 120, // последний интервал [110,120) завершён
	tunnels: [
		{ id: 'a', name: 'WARP', buckets: [{ t: 100, rx: 100, tx: 0 }, { t: 110, rx: 0, tx: 0 }] },
		{ id: 'b', name: 'Дом', buckets: [{ t: 100, rx: 0, tx: 50 }, { t: 110, rx: 500, tx: 500 }] },
	],
};

describe('barSeries', () => {
	it('speed — байт/с: (rx+tx) / stepSec по каждому туннелю', () => {
		expect(barSeries(data, 'speed')).toEqual([
			{ t: 100, parts: [{ id: 'a', value: 10 }, { id: 'b', value: 5 }] },
			{ t: 110, parts: [{ id: 'a', value: 0 }, { id: 'b', value: 100 }] },
		]);
	});
	it('traffic — байты rx+tx', () => {
		expect(barSeries(data, 'traffic')[1].parts).toEqual([{ id: 'a', value: 0 }, { id: 'b', value: 1000 }]);
	});
	it('нет туннелей — пустой ряд', () => {
		expect(barSeries({ ...data, tunnels: [] }, 'speed')).toEqual([]);
	});
});

describe('незавершённый последний интервал', () => {
	it('скорость последнего столбца — на прошедшее время, не на шаг', () => {
		expect(barSeries({ ...data, now: 112 }, 'speed')[1].parts[1].value).toBe(500);
	});
	it('средняя — на фактическую длину окна', () => {
		expect(averages({ ...data, now: 112 })[0]).toEqual({ id: 'b', name: 'Дом', rx: 500 / 12, tx: 550 / 12 });
	});
});

describe('averages', () => {
	it('байт/с за всё окно (n × stepSec), по убыванию rx+tx', () => {
		expect(averages(data)).toEqual([
			{ id: 'b', name: 'Дом', rx: 25, tx: 27.5 },
			{ id: 'a', name: 'WARP', rx: 5, tx: 0 },
		]);
	});
});

describe('tunnelColor', () => {
	it('цвета по кругу из токенов', () => {
		expect(tunnelColor(0)).toMatch(/^var\(--ndwu-color-/);
		expect(tunnelColor(0)).not.toBe(tunnelColor(1));
		expect(tunnelColor(0)).toBe(tunnelColor(5));
	});
	it('без cyan: в тёмной палитре ndw-ui-kit всё семейство cyan — #ffffff', () => {
		for (let i = 0; i < 10; i++) expect(tunnelColor(i)).not.toContain('cyan');
	});
});
