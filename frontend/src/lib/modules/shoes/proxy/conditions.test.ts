import { describe, expect, it } from 'vitest';
import type { Conditions } from './api';
import { countryChoice, cycleCountry, dropAll, fits, takeAll, toggleServer, withWords, wordsText } from './conditions';

const none: Conditions = { keep: [], drop: [] };
const NAMES = ['NL-1', 'DE-1', 'US-1'];

describe('условия «Оставить / Убрать»', () => {
	// Мутации: после «оставить» не переходить в «убрать»; не снимать прежнее условие.
	it('a country goes keep, remove, off', () => {
		const keep = cycleCountry(none, 'NL');
		expect(keep).toEqual({ keep: [{ country: 'NL' }], drop: [] });
		const drop = cycleCountry(keep, 'NL');
		expect(drop).toEqual({ keep: [], drop: [{ country: 'NL' }] });
		expect(countryChoice(drop, 'NL')).toBe('drop');
		expect(cycleCountry(drop, 'NL')).toEqual(none);
	});

	// Мутации: терять условия другого вида при вводе слов.
	it('words replace words only', () => {
		const list = withWords([{ country: 'NL' }, { word: 'old' }], ' premium ,, x3 ');
		expect(list).toEqual([{ country: 'NL' }, { word: 'premium' }, { word: 'x3' }]);
		expect(wordsText(list)).toBe('premium, x3');
	});

	// Мутации: снятую галочку писать не в «Убрать»; возвращённую — оставлять в «Убрать».
	it('unchecking a server removes it, checking brings it back', () => {
		const off = toggleServer(none, 'DE-1', false, NAMES);
		expect(off).toEqual({ keep: [], drop: [{ server: 'DE-1' }] });
		expect(toggleServer(off, 'DE-1', true, NAMES)).toEqual(none);
	});

	// Мутации: после «снять все» отмеченный сервер писать в «Убрать»-разность, а не в «Оставить».
	it('after clearing all, the picked ones become «keep»', () => {
		const cleared = dropAll({ keep: [], drop: [{ word: 'x' }] }, NAMES);
		expect(cleared.drop).toHaveLength(4);
		const one = toggleServer(cleared, 'NL-1', true, NAMES);
		expect(one).toEqual({ keep: [{ server: 'NL-1' }], drop: [{ word: 'x' }] });
		const two = toggleServer(one, 'US-1', true, NAMES);
		expect(two.keep).toEqual([{ server: 'NL-1' }, { server: 'US-1' }]);
		expect(toggleServer(one, 'NL-1', false, NAMES)).toEqual(cleared);
	});

	it('select all drops every server rule and keeps the rest', () => {
		expect(takeAll({ keep: [{ server: 'NL-1' }, { country: 'DE' }], drop: [{ server: 'US-1' }, { word: 'x' }] })).toEqual({
			keep: [{ country: 'DE' }],
			drop: [{ word: 'x' }],
		});
	});

	// Мутации: принять пустой выбор; не считать узлы прочих источников.
	it('a source fits when something is taken and all of the proxy is within the limit', () => {
		expect([fits(200, 0), fits(200, 1), fits(0, 0)]).toEqual([true, false, false]);
	});
});
