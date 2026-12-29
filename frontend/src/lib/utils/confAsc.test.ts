import { describe, expect, it } from 'vitest';
import { confAsc } from './confAsc';

describe('confAsc: маскировка из .conf', () => {
	it('берёт только [Interface], ключи без регистра, комментарии и пробелы отбрасывает', () => {
		const asc = confAsc(
			'﻿[Interface]\r\nPrivateKey = secret\r\n JC = 5 # шум\r\nJmin=40\r\nH1 = 100-200\r\nI1 = <b 0xc3=00><r 16>\r\n\r\n[Peer]\r\nS1 = 9\r\n',
		);
		expect(asc).toEqual({
			jc: 5, jmin: 40, jmax: 0, s1: 0, s2: 0, s3: 0, s4: 0,
			h1: '100-200', h2: '', h3: '', h4: '', i1: '<b 0xc3=00><r 16>', i2: '', i3: '', i4: '', i5: '',
		});
	});

	it('нечисло в числовом поле пропускается, как в ядре', () => {
		expect(confAsc('[Interface]\nJc = abc\nS2 = 7')).toMatchObject({ jc: 0, s2: 7 });
	});

	it('без маскировки — null: пустой форму не затирать', () => {
		expect(confAsc('[Interface]\nPrivateKey = a\n[Peer]\nJc = 4')).toBeNull();
		expect(confAsc('Jc = 4')).toBeNull();
		expect(confAsc('[Interface]\n# Jc = 4\n[wg-obfuscator]\nJc = 4')).toBeNull();
	});
});
