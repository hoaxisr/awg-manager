import { describe, expect, it } from 'vitest';
import { maskingText } from './masking';
import type { AwgParams } from './api';

const text = (signatureProfile: AwgParams['signatureProfile'], generated: boolean) =>
	maskingText({ id: 't', name: 'n', generated, awg: { signatureProfile, jc: 10, jmin: 40, jmax: 70, timingJitter: false, randomTrailers: false, disableCookies: false } });

describe('maskingText', () => {
	it('names the kind and who chose it', () => {
		expect(text('quic_initial', true)).toBe('QUIC, подобрана автоматически');
		expect(text('dns', false)).toBe('DNS, задана вручную');
		expect(text('dtls', true)).toBe('DTLS, подобрана автоматически');
		expect(text('custom', false)).toBe('Своя');
		expect(text('custom', true)).toBe('Подобрана автоматически');
		expect(text('none', true)).toBe('Без маскировки под протокол');
	});
});
