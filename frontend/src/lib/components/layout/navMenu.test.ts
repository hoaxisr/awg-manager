import { afterEach, describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { NAV_SECTIONS, activeNavItemId, navTitle } from './navMenu';

const at = (href: string) => activeNavItemId(new URL('http://r' + href));
const title = (href: string) => navTitle(new URL('http://r' + href));

const TABLE: [string, string][] = [
	['overview', '/'],
	['traffic', '/traffic'],
	['connections', '/diagnostics?tab=connections'],
	['pingcheck', '/diagnostics?tab=monitoring'],
	['tunnels', '/tunnels'],
	['subscriptions', '/subscriptions'],
	['freevpn', '/free-vpn'],
	['srv-wireguard', '/servers/wireguard'],
	['srv-vless', '/servers/vless'],
	['srv-telegram', '/servers/telegram'],
	['srv-external', '/servers/external'],
	['deviceproxy', '/routing?tab=fakeip&chip=inbounds'],
	['clientvpn', '/routing?tab=clientvpn'],
	['policy', '/routing?tab=policy'],
	['dns', '/diagnostics?tab=dns'],
	['engine', '/engine/shoes'],
	['firc', '/routing?tab=firc'],
	['singbox', '/routing?tab=singbox'],
	['autolist', '/routing?tab=autolist'],
	['geodata', '/routing?tab=geodata'],
	['settings', '/settings'],
	['updates', '/settings?tab=updates'],
	['packages', '/diagnostics?tab=system&view=packages'],
	['system', '/diagnostics?tab=system'],
	['terminal', '/terminal'],
	['logs', '/diagnostics?tab=logs'],
	['report', '/diagnostics?tab=checks'],
	['backup', '/settings?tab=system'],
];

afterEach(() => locale.set('ru'));

describe('navMenu', () => {
	it('пункты и адреса — по таблице, в порядке разделов', () => {
		expect(NAV_SECTIONS.flatMap((s) => s.items.map((i) => [i.id, i.href]))).toEqual(TABLE);
		expect(NAV_SECTIONS.map((s) => [s.id, s.icon])).toEqual([
			['status', 'stat'],
			['internet', 'globe'],
			['servers', 'router'],
			['home', 'lan'],
			['rules', 'shield'],
			['manage', 'settings'],
		]);
	});

	it.each(TABLE)('%s: адрес %s подсвечивает этот пункт', (id, href) => {
		expect(at(href)).toBe(id);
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

	it('у каждой из четырёх страниц «Серверов» — свой пункт', () => {
		expect(at('/servers/wireguard')).toBe('srv-wireguard');
		expect(at('/servers/vless')).toBe('srv-vless');
		expect(at('/servers/telegram')).toBe('srv-telegram');
		expect(at('/servers/external')).toBe('srv-external');
		expect(at('/servers/external?focus=dispatcher')).toBe('srv-external');
	});

	it('подсветка следует за фактическим URL после отскока', () => {
		expect(at('/routing?tab=firc')).toBe('firc');
		expect(at('/routing?tab=fakeip')).toBe('singbox');
		expect(at('/settings?tab=components')).toBe('updates');
	});

	it('адрес без вкладки = вкладка по умолчанию страницы (Tabs убирает её из адреса)', () => {
		expect(at('/routing')).toBe('firc');
		expect(at('/diagnostics')).toBe('logs');
	});

	it('заголовок страницы — название её пункта', () => {
		expect(title('/diagnostics?tab=monitoring')).toBe('Мониторинг доступности');
		expect(title('/diagnostics?tab=system&view=packages')).toBe('Пакеты opkg');
		expect(title('/diagnostics?tab=system&view=ports')).toBe('Система');
		expect(title('/routing')).toBe('AWGM Route');
		expect(title('/settings?tab=access')).toBe('Настройки панели');
		expect(title('/settings?tab=system')).toBe('Система и резервные копии');
		expect(title('/settings?tab=updates')).toBe('Обновления и компоненты');
		expect(title('/settings?tab=components')).toBe('Компоненты');
		expect(title('/tunnels/abc')).toBe('');
	});

	it('неизвестная страница → null', () => {
		expect(at('/terms')).toBeNull();
		expect(at('/tunnels/abc')).toBeNull();
	});

	it('пункт «Бесплатные VPN» подписан по-русски', () => {
		const item = NAV_SECTIONS.flatMap((s) => s.items).find((i) => i.id === 'freevpn');
		expect(item?.label()).toBe('Бесплатные VPN');
	});

	it('nav has the engine item first in rules', () => {
		expect(NAV_SECTIONS.find((x) => x.id === 'rules')?.items[0]).toMatchObject({ id: 'engine', href: '/engine/shoes' });
		expect(title('/engine/shoes')).toBe('Маршрутизация');
		// Правка правила — на том же пункте.
		expect(at('/engine/shoes?rule=new')).toBe('engine');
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
