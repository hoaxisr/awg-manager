// @vitest-environment node
import { expect, it } from 'vitest';
import type { Model } from './api';
import { model } from './fixtures.test-helper';
import { restarts } from './model';

// Мутация: не смотреть на пул, на каталог или на то, что Fake DNS выключен; предупреждать о любой правке → красный.
it('shoes restarts only for the Fake DNS pool and the copies of the lists', () => {
	const from = model();
	const to = (changes: Partial<Model>) => restarts(from, { ...from, ...changes });
	const { enabled, ipv6Range } = from.fakeIp;
	expect(enabled).toBe(true);
	expect(to({ ruleCacheDir: 'shoes-rules' })).toBe(true);
	expect(to({ fakeIp: { ...from.fakeIp, enabled: false } })).toBe(true);
	expect(to({ fakeIp: { ...from.fakeIp, ipv4Range: '10.9.0.0/16' } })).toBe(true);
	expect(to({ fakeIp: { ...from.fakeIp, ipv6Range: ipv6Range ? null : 'fc01::/64' } })).toBe(true);
	expect([to({}), to({ fakeIp: { ...from.fakeIp } }), to({ rules: [], groups: [], ruleSets: [] })]).toEqual([false, false, false]);
	const off = { ...from, fakeIp: { ...from.fakeIp, enabled: false } };
	expect(restarts(off, { ...off, fakeIp: { ...off.fakeIp, ipv4Range: '10.9.0.0/16' } })).toBe(false);
});
