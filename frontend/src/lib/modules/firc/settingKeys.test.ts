import { describe, expect, it } from 'vitest';
import { FIELDS, fineSets, periodText, sameValue, shownOf, valueOf } from './settingKeys';
import { m } from '$lib/i18n';

describe('ключи настроек', () => {
	// Мутация: не переворачивать.
	it('a «disable» key is shown as «enabled» and written back', () => {
		expect(shownOf('app.dnsProxy.disableStats', false)).toBe(true);
		expect(valueOf('app.dnsProxy.disableStats', true, true)).toBe(false);
		expect(shownOf('app.autolist.recheck', false)).toBe(false);
	});

	it('turns the typed text into what the file holds', () => {
		expect(valueOf('app.check.interval', '45', 30)).toBe(45);
		expect(valueOf('app.check.interval', '4x', 30)).toBe('4x');
		expect(valueOf('app.check.url', ' http://a.test ', '')).toBe('http://a.test');
		expect(valueOf('app.autolist.exclude', 'A.test.\n\nb.test, a.test\n', [])).toEqual(['a.test', 'b.test']);
		expect(shownOf('app.autolist.recheckInterval', 21600)).toBe('6');
		expect(valueOf('app.autolist.recheckInterval', '1,5', 21600)).toBe(5400);
	});

	it('the order of names means nothing', () => {
		expect(sameValue(['br0', 'br1'], ['br1', 'br0'])).toBe(true);
		expect(sameValue(['br0'], ['br1'])).toBe(false);
		expect(sameValue(30, '30')).toBe(false);
	});

	it('words a period', () => {
		expect(periodText(21600)).toBe(m.m_firc_set_hours({ count: 6 }));
		expect(periodText(600)).toBe(m.m_firc_set_minutes({ count: 10 }));
	});

	it('every fine setting has a field', () => {
		for (const key of Object.values(fineSets).flat()) expect(FIELDS[key], key).toBeDefined();
	});
});
