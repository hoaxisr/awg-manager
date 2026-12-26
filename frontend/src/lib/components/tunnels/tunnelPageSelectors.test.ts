import { describe, it, expect } from 'vitest';
import { matchQuery } from './tunnelPageSelectors';

describe('отбор списков', () => {

	it('matchQuery: пустой запрос всегда true, поиск без регистра', () => {
		expect(matchQuery(['Abc'], '')).toBe(true);
		expect(matchQuery(['Frankfurt', null], 'frank')).toBe(true);
		expect(matchQuery([undefined, 'x'], 'zzz')).toBe(false);
	});
});
