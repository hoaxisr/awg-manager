import { describe, it, expect } from 'vitest';
import { latestPositiveDelay, matchQuery } from './tunnelPageSelectors';

describe('отбор списков', () => {
	it('latestPositiveDelay: неудачная или пустая проба — нет данных', () => {
		expect(latestPositiveDelay([])).toBeNull();
		expect(latestPositiveDelay([90, 0])).toBeNull();
		expect(latestPositiveDelay([0, 90])).toBe(90);
	});

	it('matchQuery: пустой запрос всегда true, поиск без регистра', () => {
		expect(matchQuery(['Abc'], '')).toBe(true);
		expect(matchQuery(['Frankfurt', null], 'frank')).toBe(true);
		expect(matchQuery([undefined, 'x'], 'zzz')).toBe(false);
	});
});
