import { describe, it, expect } from 'vitest';
import type { CatalogPreset } from '$lib/types';
import { isFircApplicablePreset, presetToFircGroup } from './catalog-firc';

const preset = (id: string, engines: CatalogPreset['engines'], extra: Partial<CatalogPreset> = {}): CatalogPreset => ({
	id,
	name: id.toUpperCase(),
	iconSlug: '',
	category: 'media',
	origin: 'builtin',
	engines,
	...extra,
});

describe('presetToFircGroup', () => {
	it('SRS-наборы — списки группы, без правил', () => {
		const p = preset('yt', {
			singbox: { ruleSets: [{ tag: 't', url: 'https://x/a.srs' }], action: 'tunnel' },
			dns: { domains: ['a.com'] },
		});
		const g = presetToFircGroup(p, [p], 'opkgtun0');
		expect(g.lists).toEqual([{ url: 'https://x/a.srs' }]);
		expect(g.rules).toEqual([]);
		expect(g).toMatchObject({ name: 'YT', enable: true, interface: 'opkgtun0' });
	});

	it('только DNS: домены — namespace, подсети по семейству', () => {
		const p = preset('d', { dns: { domains: ['a.com'], subnets: ['1.2.3.0/24', '2001:db8::/32'] } });
		const g = presetToFircGroup(p, [p], 'wg0');
		expect(g.lists).toEqual([]);
		expect(g.rules).toEqual([
			{ type: 'namespace', rule: 'a.com', enable: true },
			{ type: 'subnet', rule: '1.2.3.0/24', enable: true },
			{ type: 'subnet6', rule: '2001:db8::/32', enable: true },
		]);
	});

	it('пресет-блокировка (action reject) — группа block, выбранный интерфейс не берётся', () => {
		const p = preset('ads', { singbox: { ruleSets: [{ tag: 't', url: 'https://x/ads.srs' }], action: 'reject' } });
		expect(presetToFircGroup(p, [p], 'opkgtun0').interface).toBe('block');
	});

	it('geo-теги пропускаются: firc их не примет', () => {
		const p = preset('g', { dns: { domains: ['a.com', 'geoip:ru'] } });
		expect(presetToFircGroup(p, [p], 'wg0').rules.map((r) => r.rule)).toEqual(['a.com']);
	});

	it('подписка — список группы', () => {
		const p = preset('s', { dns: { subscriptionUrl: 'https://x/l.lst' } });
		const g = presetToFircGroup(p, [p], 'wg0');
		expect(g.lists).toEqual([{ url: 'https://x/l.lst' }]);
		expect(g.rules).toEqual([]);
	});

	it('составной без своих данных — правила всех вошедших', () => {
		const c1 = preset('c1', { dns: { domains: ['one.com'] } });
		const c2 = preset('c2', { dns: { domains: ['two.com'] } });
		const parent = preset('p', { dns: {} }, { covers: ['c1', 'c2'] });
		const g = presetToFircGroup(parent, [parent, c1, c2], 'wg0');
		expect(g.rules.map((r) => r.rule)).toEqual(['one.com', 'two.com']);
	});

	it('значок — имя из каталога firc без учёта регистра', () => {
		const p = preset('yt', { dns: { domains: ['a.com'] } }, { iconSlug: 'youtube' });
		expect(presetToFircGroup(p, [p], 'wg0').icon).toBe('YouTube');
		const q = preset('zz', { dns: { domains: ['a.com'] } }, { iconSlug: 'zzz-none' });
		expect(presetToFircGroup(q, [q], 'wg0')).not.toHaveProperty('icon');
	});
});

describe('isFircApplicablePreset', () => {
	it('нужны SRS или DNS-данные', () => {
		const empty = preset('e', {});
		const srs = preset('s', { singbox: { ruleSets: [{ tag: 't', url: 'https://x/a.srs' }], action: 'tunnel' } });
		const dns = preset('d', { dns: { domains: ['a.com'] } });
		expect(isFircApplicablePreset(empty, [empty])).toBe(false);
		expect(isFircApplicablePreset(srs, [srs])).toBe(true);
		expect(isFircApplicablePreset(dns, [dns])).toBe(true);
	});
});
