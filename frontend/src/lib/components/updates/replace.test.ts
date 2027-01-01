import { describe, expect, it } from 'vitest';
import type { ModuleRow } from '$lib/api/coreModules';
import { both, catalog, engineEntry, engineRow, entry, pending, row } from './fixtures.test-helper';
import { engineText, pendingSwap, pick, swapOf, tightSwap } from './replace';
import { initialChecked, pickSummary } from './view';

const cat = catalog({
	modules: [engineEntry('firc'), engineEntry('shoes'), entry('tg'), entry('needs', { requires: ['shoes'] }), entry('uses', { requires: ['firc'] })],
});

describe('pick', () => {
	const firc = [engineRow('firc'), row('tg')];
	const after = (list: ModuleRow[], ...clicks: [string, boolean][]) =>
		[...clicks.reduce((set, [name, on]) => pick(list, cat, set, name, on), initialChecked(list))].sort();

	it('a ticked engine unticks the installed one and nothing else', () => {
		expect(after(firc, ['shoes', true])).toEqual(['shoes', 'tg']);
		expect(after([...firc, row('uses')], ['shoes', true])).toEqual(['shoes', 'tg']);
	});

	it('an engine pulled in as a requirement does the same', () => {
		expect(after(firc, ['needs', true])).toEqual(['needs', 'shoes', 'tg']);
	});

	it('unticking the new engine brings the installed one back', () => {
		expect(after(firc, ['shoes', true], ['shoes', false])).toEqual(['firc', 'tg']);
		expect(after(firc, ['shoes', true], ['firc', true])).toEqual(['firc', 'tg']);
	});

	it('an installed engine can be removed without a replacement', () => {
		expect(after(firc, ['firc', false])).toEqual(['tg']);
		expect(after([row('tg')], ['firc', true], ['shoes', true])).toEqual(['shoes', 'tg']);
	});

	it('the group of an unreadable engine is taken from the catalog', () => {
		expect(after([row('firc')], ['shoes', true])).toEqual(['shoes']);
	});
});

it('swapOf names the pair only when one engine goes and another comes', () => {
	const list = [engineRow('firc'), row('tg')];
	const swap = (...checked: string[]) => swapOf(list, cat, pickSummary(list, cat, new Set(checked)));
	expect(swap('shoes', 'tg')).toEqual({ old: 'firc', next: 'shoes' });
	expect(swap('tg')).toBeNull();
	expect(swap('firc', 'shoes', 'tg')).toBeNull();
	expect(swap('firc')).toBeNull();
});

// Счёт ядра: архив, распакованное и запас — рядом с прежним.
it('tightSwap counts both engines on the disk', () => {
	const at = (freeBytes: number | null) => tightSwap({ ...cat, freeBytes, reserveBytes: 50 }, { old: 'firc', next: 'shoes' });
	expect([at(1149), at(1150), at(null)]).toEqual([true, false, false]);
});

describe('сторонний движок', () => {
	const at = (locks: string[] = [], over = {}) => pending({ exclusive: { group: 'routing', locks: locks.map((title) => ({ title })) }, ...over });
	const firc = engineRow('firc', 'Движок FIRC');

	it('replaces the installed engine of its group', () => {
		expect(pendingSwap(at(), [row('tg'), firc], cat)).toEqual({ old: 'firc', next: 'x-foo' });
		expect(engineText(at(), [firc], cat, 'ru')).toBe('Заменит «Движок FIRC». Настройки сохранятся.');
	});

	it('replaces nobody when the place is free, is its own or is another one', () => {
		const other = row('dns', { title: both('DNS'), exclusive: { group: 'dns' } });
		for (const list of [[], [other], [engineRow('x-foo')], [engineRow('x-foo'), firc]]) expect(pendingSwap(at(), list, cat)).toBeNull();
		expect(pendingSwap(pending(), [firc], cat)).toBeNull();
	});

	it('names the services it does not get along with', () => {
		expect(engineText(at(['FIRC', 'Zapret']), [], cat, 'ru')).toBe('Установлен может быть только один компонент маршрутизации. Не работает одновременно с: FIRC, Zapret.');
		expect(engineText(pending(), [firc], cat, 'ru')).toBeNull();
	});
});
