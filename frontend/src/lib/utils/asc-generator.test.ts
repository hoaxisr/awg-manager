import { describe, expect, it } from 'vitest';
import { generateASCParams } from './asc-generator';

describe('generateASCParams', () => {
	it('sends at least eight junk packets: the provider filter drops a handshake after fewer than seven', () => {
		for (let i = 0; i < 200; i++) {
			const { jc } = generateASCParams({ extended: true, hRanges: true });
			expect(jc).toBeGreaterThanOrEqual(8);
			expect(jc).toBeLessThanOrEqual(10);
		}
	});
});
