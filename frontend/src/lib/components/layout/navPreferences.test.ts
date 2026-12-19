import { afterEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { locale } from '$lib/i18n';
import { defaults, normalize, preferences, preferenceKey, reorder, sections } from './navPreferences';
import { activeNavItemId, filterSections, navItems, NAV_SECTIONS } from './navMenu';
afterEach(() => {
	vi.restoreAllMocks();
	localStorage.clear();
	preferences.init();
	locale.set('ru');
});
describe('sidebar registry', () => {
	it('exposes 32 unique destinations, one owner per item', () => {
		expect(navItems).toHaveLength(32);
		expect(new Set(navItems.map((i) => i.id)).size).toBe(32);
		expect(new Set(navItems.map((i) => i.href)).size).toBe(32);
		expect(defaults().groups.map((g) => g.id)).toEqual([
			'status',
			'internet',
			'rules',
			'home',
			'servers',
			'tools',
			'manage',
		]);
		expect(defaults().expanded).toEqual(['status', 'internet', 'rules', 'favorites']);
		expect(navItems.some((i) => /multiwan/i.test(i.id))).toBe(false);
	});
	it.each(navItems)('$id resolves even with unrelated confirmation parameters', ({ href, id }) => {
		const u = new URL(href, 'http://localhost');
		u.searchParams.set('confirm', '1');
		expect(activeNavItemId(u)).toBe(id);
		expect(u.searchParams.get('confirm')).toBe('1');
	});
	it.each(['ru', 'en'] as const)('finds aliases across translations in %s', (lang) => {
		locale.set(lang);
		for (const [q, id] of Object.entries({
			warp: 'freevpn',
			сканер: 'freevpn',
			tproxy: 'singbox',
			fakeip: 'deviceproxy',
			firc: 'firc',
			mtproto: 'srv-telegram',
			cli: 'terminal',
			opkg: 'packages',
			keendns: 'srv-external',
			backup: 'backup',
			бэкап: 'backup',
			xray: 'srv-vless',
			туннели: 'tunnels',
			tunnels: 'tunnels',
		})) {
			expect(
				filterSections(NAV_SECTIONS, q).flatMap((g) => g.items.map((i) => i.id)),
				q,
			).toContain(id);
		}
	});
	it('supports bare and explicit routing links', () => {
		expect(activeNavItemId(new URL('http://localhost/routing'), 'singbox')).toBe('singbox');
		expect(activeNavItemId(new URL('http://localhost/routing?tab=firc'), 'singbox')).toBe('firc');
	});
});
describe('personal layout', () => {
	it('preserves order and empty groups after moving all entries', () => {
		const d = defaults();
		d.favorites = ['overview'];
		d.groups[1].items.push(...d.groups[0].items.splice(0));
		reorder(d.groups, 0, 1);
		reorder(d.groups[0].items, 0, 1);
		preferences.set(d);
		preferences.init();
		expect(get(preferences)).toEqual(d);
		expect(filterSections(sections(d), '')).toHaveLength(6);
		expect(normalize(d)).toEqual(d);
	});
	it('repairs duplicates, unknown sections, deleted and new functions', () => {
		const p = normalize({
			version: 1,
			groups: [
				{ id: 'tools', items: ['overview', 'overview', 'unknown'] },
				{ id: 'tools', items: ['logs'] },
				{ id: 'other', items: ['traffic'] },
			],
			favorites: ['logs', 'logs', null, 'unknown'],
			expanded: ['x', 'tools'],
		});
		expect(p.groups[0].items[0]).toBe('overview');
		expect(p.favorites).toEqual(['logs']);
		expect(p.expanded).toEqual(['tools']);
		expect(p.groups.flatMap((g) => g.items).sort()).toEqual(navItems.map((i) => i.id).sort());
	});
	it.each(['{', 'null', '{"version":2}'])('recovers from invalid storage %s', (raw) => {
		localStorage.setItem(preferenceKey, raw);
		preferences.init();
		expect(get(preferences)).toEqual(defaults());
	});
	it('remains usable without storage', () => {
		vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
			throw Error('quota');
		});
		preferences.set({ ...defaults(), favorites: ['traffic'] });
		expect(get(preferences).favorites).toEqual(['traffic']);
	});
});
