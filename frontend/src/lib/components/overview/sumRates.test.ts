import { describe, expect, it } from 'vitest';
import { sumRates } from './sumRates';

describe('sumRates', () => {
	it('складывает по правому краю: последние точки совпадают, недостающие слева — 0', () => {
		expect(sumRates([{ rx: [1, 2, 3], tx: [0, 0, 1] }, { rx: [5], tx: [2] }])).toEqual({ rx: [1, 2, 8], tx: [0, 0, 3] });
	});
	it('нет туннелей — пустые ряды', () => {
		expect(sumRates([])).toEqual({ rx: [], tx: [] });
	});
});
