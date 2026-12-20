import { afterEach, describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { NAV_SECTIONS, activeNavItemId } from './navMenu';

const at = (href: string) => activeNavItemId(new URL('http://r' + href));

const TABLE: [string, string][] = [
	['overview', '/'],
	['traffic', '/traffic'],
	['connections', '/diagnostics?tab=connections'],
	['pingcheck', '/diagnostics?tab=monitoring'],
	['tunnels', '/tunnels'],
	['subscriptions', '/subscriptions'],
	['freevpn', '/free-vpn'],
	['firc', '/routing?tab=firc'],
	['singbox', '/routing?tab=singbox'],
	['autolist', '/routing?tab=autolist'],
	['geodata', '/routing?tab=geodata'],
	['clientvpn', '/routing?tab=clientvpn'],
	['deviceproxy', '/routing?tab=fakeip&chip=inbounds'],
	['policy', '/routing?tab=policy'],
	['dns', '/diagnostics?tab=dns'],
	['srv-wireguard', '/servers?type=wireguard'],
	['srv-vless', '/servers?type=vless'],
	['srv-telegram', '/servers?type=telegram'],
	['srv-external', '/diagnostics?tab=keendns'],
	['logs', '/diagnostics?tab=logs'],
	['report', '/diagnostics?tab=checks'],
	['terminal', '/terminal'],
	['files', '/diagnostics?tab=system&view=files'],
	['services', '/diagnostics?tab=system&view=services'],
	['processes', '/diagnostics?tab=system&view=processes'],
	['ports', '/diagnostics?tab=system&view=ports'],
	['packages', '/diagnostics?tab=system&view=packages'],
	['settings', '/settings'],
	['updates', '/settings?tab=updates'],
	['components', '/settings?tab=components'],
	['access', '/settings?tab=access'],
	['backup', '/settings?tab=backup'],
];

afterEach(() => locale.set('ru'));

describe('navMenu', () => {
	it('пункты и адреса — по таблице, в порядке разделов', () => {
		expect(NAV_SECTIONS.flatMap((s) => s.items.map((i) => [i.id, i.href]))).toEqual(TABLE);
		expect(NAV_SECTIONS.map((s) => [s.id, s.icon])).toEqual([
			['status', 'stat'],
			['internet', 'globe'],
			['rules', 'shield'],
			['home', 'lan'],
			['servers', 'router'],
			['tools', 'cli'],
			['manage', 'settings'],
		]);
	});

	it.each(TABLE)('%s: адрес %s подсвечивает свой пункт', (id, href) => {
		expect(at(href)).toBe(id);
	});

	it.each([
		['/settings?tab=system', 'settings'],
		['/settings?tab=system#settings-backup', 'backup'],
		['/settings?tab=backup', 'backup'],
		['/servers?type=dispatcher', 'srv-external'],
		['/routing?tab=fakeip&chip=inbounds', 'deviceproxy'],
	])('keeps the correct sidebar entry for %s', (url, expected) => {
		expect(at(url)).toBe(expected);
	});

	it('лишние параметры не мешают', () => {
		expect(at('/routing?tab=fakeip&chip=inbounds&x=1')).toBe('deviceproxy');
		expect(at('/routing?tab=fakeip&chip=dns')).toBe('singbox');
	});

	it('пункт без параметров совпадает с любой вкладкой своей страницы, если нет более точного', () => {
		expect(at('/settings')).toBe('settings');
		expect(at('/settings?tab=general')).toBe('settings');
		expect(at('/settings?tab=updates')).toBe('updates');
		expect(at('/')).toBe('overview');
		expect(at('/tunnels')).toBe('tunnels');
		expect(at('/tunnels?tab=xray')).toBe('tunnels');
		expect(at('/free-vpn?tab=autopilot')).toBe('freevpn');
	});

	it('подсветка следует за фактическим URL после отскока', () => {
		expect(at('/routing?tab=firc')).toBe('firc');
		expect(at('/routing?tab=fakeip')).toBe('singbox');
	});

	it('адрес без вкладки = вкладка по умолчанию страницы (Tabs убирает её из адреса)', () => {
		expect(at('/routing')).toBe('firc');
		expect(at('/diagnostics')).toBe('logs');
	});

	it('неизвестная страница → null', () => {
		expect(at('/terms')).toBeNull();
		expect(at('/tunnels/abc')).toBeNull();
	});

	it('пункт «Бесплатные VPN» подписан по-русски', () => {
		const item = NAV_SECTIONS.flatMap((s) => s.items).find((i) => i.id === 'freevpn');
		expect(item?.label()).toBe('Бесплатные VPN');
	});

	it('у каждого пункта есть подпись на обоих языках', () => {
		for (const lang of ['ru', 'en'] as const) {
			locale.set(lang);
			for (const s of NAV_SECTIONS) {
				expect(s.label()).toBeTruthy();
				expect(s.label()).not.toMatch(/^nav_/);
				for (const i of s.items) {
					expect(i.label()).toBeTruthy();
					expect(i.label()).not.toMatch(/^nav_/);
				}
			}
		}
	});
});
