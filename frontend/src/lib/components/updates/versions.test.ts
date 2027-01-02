import { describe, expect, it } from 'vitest';
import type { CatalogEntry, ModuleRow } from '$lib/api/coreModules';
import { both, entry, row } from './fixtures.test-helper';
import { blockText, versionOf } from './versions';

const at = (over: Partial<CatalogEntry>, r: Partial<ModuleRow> = {}) => {
	const v = versionOf(row('a', { version: '1.9.0', ...r }), entry('a', { size: 956, ...over }), 'ru');
	return [v.now, v.next, v.update, v.block && blockText(v.block)];
};
const core = { needsCore: '3.0.0~beta8' };

describe('versionOf', () => {
	it.each<[string, Partial<CatalogEntry>, Partial<ModuleRow>, unknown[]]>([
		['вышла новее', { version: '1.10.0', update: true }, {}, ['1.9.0', '1.10.0', true, null]],
		['та же', { version: '1.9.0' }, {}, ['1.9.0', null, false, null]],
		['стоит новее списка', { version: '1.8.0' }, {}, ['1.9.0', null, false, null]],
		['новее, но под другой AWG Manager', { version: '1.10.0', ...core }, {}, ['1.9.0', '1.10.0', false, 'Нужен AWG Manager 3.0.0~beta8']],
		['новее, а версии для этого нет', { version: '1.10.0', noVersion: true }, {}, ['1.9.0', '1.10.0', false, 'Нет версии для этого AWG Manager']],
		['стоит новее негодной из списка', { version: '1.8.0', ...core }, {}, ['1.9.0', null, false, null]],
		// Версия беты больше числом, но этому ядру не годится: годной нет и в списке.
		['стоящая негодна, и ставить нечего', { version: '1.0.0', noVersion: true }, { version: '3.0.0~beta6', state: 'outdated' }, ['3.0.0~beta6', '1.0.0', false, 'Нет версии для этого AWG Manager']],
		['та же негодна', { version: '1.9.0', ...core }, { state: 'outdated' }, ['1.9.0', null, false, 'Нужен AWG Manager 3.0.0~beta8']],
		['доделать обновление до той же', { version: '1.9.0', update: true }, { state: 'outdated' }, ['1.9.0', null, true, null]],
		['файлы не прочитаны', { version: '1.9.0', update: true }, { version: undefined, state: 'failed' }, [null, '1.9.0', true, null]],
	])('%s', (_, e, r, expected) => {
		expect(at(e, r)).toEqual(expected);
	});

	it('что нового — по строке на пункт, на языке панели и только у той, что можно поставить', () => {
		const e = { version: '2.0.0', notes: { ru: 'раз\nдва', en: 'one' } };
		expect(versionOf(row('a'), entry('a', { ...e, update: true }), 'ru').notes).toEqual(['раз', 'два']);
		expect(versionOf(row('a'), entry('a', { ...e, update: true }), 'en').notes).toEqual(['one']);
		expect(versionOf(row('a', { state: 'outdated' }), entry('a', { ...e, ...core }), 'ru').notes).toEqual([]);
	});

	it('стороннего в списке нет — только его версия', () => {
		expect(versionOf(row('x-a', { title: both('A'), version: '0.5' }), undefined, 'ru')).toMatchObject({ now: '0.5', next: null, update: false });
	});
});
