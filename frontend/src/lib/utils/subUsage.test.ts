import { describe, expect, it } from 'vitest';
import { expiryText, expiryTone, trafficText, trafficTone } from './subUsage';

const DAY = 86400;
const NOW = 1_800_000_000;
const GB = 1024 ** 3;
const u = (used: number, total: number | null, expire: number | null) => ({ used, total, expire });

describe('subscription usage', () => {
	it('words say the limit and the end', () => {
		expect(trafficText(u(GB, 10 * GB, null))).toBe('1 ГБ из 10 ГБ');
		expect(trafficText(u(GB, null, null))).toBe('1 ГБ, без лимита');
		expect(expiryText(u(0, null, null), NOW)).toBe('без срока');
		expect(expiryText(u(0, null, NOW + DAY), NOW)).toMatch(/^до /);
		expect(expiryText(u(0, null, NOW), NOW)).toMatch(/^закончилась /);
	});

	// Мутация: порог 0,9 → 1 или 3 дня → 0 → красный.
	it('tones warn before the end', () => {
		expect([0.5, 0.9, 1].map((x) => trafficTone(u(x * GB, GB, null)))).toEqual([undefined, 'warning', 'error']);
		expect(trafficTone(u(5 * GB, null, null))).toBeUndefined();
		expect([4 * DAY, 3 * DAY, 0].map((left) => expiryTone(u(0, null, NOW + left), NOW))).toEqual([undefined, 'warning', 'error']);
	});
});
