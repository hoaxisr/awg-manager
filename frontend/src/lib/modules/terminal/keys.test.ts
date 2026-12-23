import { describe, expect, it } from 'vitest';
import { keyBytes, withCtrl } from './keys';

describe('terminal keys', () => {
	it('keyBytes: стрелки — по режиму клавиш курсора', () => {
		const arrows = ['Up', 'Down', 'Right', 'Left'] as const;
		expect(arrows.map((k) => keyBytes(k, false))).toEqual(['\x1b[A', '\x1b[B', '\x1b[C', '\x1b[D']);
		expect(arrows.map((k) => keyBytes(k, true))).toEqual(['\x1bOA', '\x1bOB', '\x1bOC', '\x1bOD']);
	});

	it('keyBytes: остальные от режима не зависят', () => {
		for (const mode of [false, true]) {
			expect((['Esc', 'Tab', '/'] as const).map((k) => keyBytes(k, mode))).toEqual(['\x1b', '\t', '/']);
		}
	});

	it('withCtrl: буквы обоих регистров и знаки, у которых есть код', () => {
		expect(withCtrl('c')).toBe('\x03');
		expect(withCtrl('C')).toBe('\x03');
		expect(withCtrl('z')).toBe('\x1a');
		expect(withCtrl('[')).toBe('\x1b');
		expect(withCtrl('\\')).toBe('\x1c');
	});

	it('withCtrl: null — без кода и не один знак', () => {
		expect(['1', 'ж', '', 'ab', 'чс', '\x1b[A', '`', '{'].map(withCtrl)).toEqual(Array(8).fill(null));
	});

	it('withCtrl: ЙЦУКЕН — по клавише, а не по виду буквы', () => {
		expect([...'сСяфйь'].map(withCtrl)).toEqual(['\x03', '\x03', '\x1a', '\x01', '\x11', '\x0d']);
		expect([...'хъ'].map(withCtrl)).toEqual(['\x1b', '\x1d']);
	});
});
