import { afterEach, describe, expect, it } from 'vitest';
import type { MenuItem, ModuleRow, ModuleState } from '$lib/api/coreModules';
import { locale } from '$lib/i18n';
import { rustSource } from '$lib/test-utils/rustSource';
import { NAV_SECTIONS, activeNavItem, buildMenu, navTitle } from './navMenu';

const both = (ru: string, en = ru) => ({ ru, en });
const item = (section: MenuItem['section'], id: string, href: string, order: number): MenuItem => ({
	section,
	id,
	href,
	order,
	label: both(`${id}-ru`, `${id}-en`),
});
const mod = (name: string, menu: MenuItem[], state: ModuleState = 'running') => ({ name, state, menu }) as ModuleRow;
const vpn = { id: 'vpn', label: both('ВПН', 'VPN'), icon: 'lan' };
const shoes = mod('shoes', [item('rules', 'engine', '/engine/shoes', 10)]);
const freevpn = mod('freevpn', [item('internet', 'freevpn', '/free-vpn', 300)]);

const menu = (...rows: ModuleRow[]) => buildMenu(NAV_SECTIONS, rows, 'ru');
const shape = (...rows: ModuleRow[]) => menu(...rows).map((s) => [s.id, s.items.map((i) => i.id)]);
const at = (href: string, ...rows: ModuleRow[]) => activeNavItem(menu(...rows), new URL('http://r' + href))?.id ?? null;

const CORE = [
	['status', ['overview', 'traffic']],
	['internet', ['tunnels']],
	['rules', ['external-access']],
	['system', ['settings', 'updates', 'logs', 'diagnostics']],
];

afterEach(() => locale.set('ru'));

describe('navMenu', () => {
	it('menu_sections_match_manifest_enum', () => {
		const rust = rustSource('awgm-proto/src/manifest.rs');
		const body = /pub enum ShellSection \{([^}]*)\}/.exec(rust)![1];
		const ids = body.split(',').map((v) => v.trim().toLowerCase()).filter(Boolean);
		expect(NAV_SECTIONS.map((s) => s.id)).toEqual(ids);
	});

	it('menu_empty_section_hidden', () => {
		expect(shape()).toEqual(CORE);
	});

	it('menu_merges_by_order', () => {
		expect(shape(shoes, freevpn)).toEqual([
			['status', ['overview', 'traffic']],
			['internet', ['tunnels', 'freevpn']],
			['rules', ['engine', 'external-access']],
			['system', ['settings', 'updates', 'logs', 'diagnostics']],
		]);
	});

	// Мутация: вернуть пункт в ядро → красный.
	it('пункт копии приходит только с компонентом и встаёт между обновлениями и журналом', () => {
		const backup = mod('backup', [item('system', 'backup', '/backup', 105)]);
		expect(shape(backup).at(-1)).toEqual(['system', ['settings', 'updates', 'backup', 'logs', 'diagnostics']]);
		expect(shape().at(-1)).toEqual(['system', ['settings', 'updates', 'logs', 'diagnostics']]);
	});

	it('равный order — сначала ядро, дальше по имени компонента, а не по порядку ответа', () => {
		const a = mod('a', [item('system', 'a', '/a', 100)]);
		const b = mod('b', [item('system', 'b', '/b', 100)]);
		expect(shape(b, a).at(-1)).toEqual(['system', ['settings', 'updates', 'a', 'b', 'logs', 'diagnostics']]);
	});

	it('menu_skips_outdated', () => {
		expect(shape({ ...shoes, state: 'outdated' })).toEqual(CORE);
		expect(shape({ ...shoes, state: 'stopped' })).not.toEqual(CORE);
	});

	it('menu_new_section_after_core', () => {
		const third = mod('x-foo', [item(vpn, 'foo', '/x/foo', 1)]);
		const second = mod('x-bar', [item(vpn, 'bar', '/x/bar', 1)]);
		const built = menu(third, second);
		expect(built.map((s) => s.id)).toEqual(['status', 'internet', 'rules', 'system', 'vpn']);
		const last = built.at(-1)!;
		expect([last.label(), last.icon, last.items.map((i) => i.id)]).toEqual(['ВПН', 'lan', ['bar', 'foo']]);
		expect(buildMenu(NAV_SECTIONS, [third], 'en').at(-1)!.label()).toBe('VPN');
	});

	it('незнакомый значок нового раздела — значок по умолчанию', () => {
		for (const icon of ['rocket', 'toString']) {
			const row = mod('x-foo', [item({ ...vpn, icon }, 'foo', '/x/foo', 1)]);
			expect(menu(row).at(-1)!.icon).toBe('menu_burger');
		}
	});

	it('menu_item_without_module_absent', () => {
		const ids = menu(shoes).flatMap((s) => s.items.map((i) => i.id));
		expect(ids).not.toContain('terminal');
		expect(ids).not.toContain('freevpn');
	});

	it('сборка меню не копит пункты в разделах ядра', () => {
		menu(shoes);
		expect(shape()).toEqual(CORE);
	});

	it('пункт компонента подсвечен и на вложенных адресах, ядра — только на своём', () => {
		const foo = mod('x-foo', [item(vpn, 'foo', '/x/foo', 1), item(vpn, 'deep', '/x/foo/deep', 2)]);
		expect(at('/engine/shoes/rule/1', shoes)).toBe('engine');
		expect(at('/engine/shoes?rule=new', shoes)).toBe('engine');
		expect(at('/x/foo/bar', foo)).toBe('foo');
		expect(at('/x/foo/deep/er', foo)).toBe('deep');
		expect(at('/x/foobar', foo)).toBeNull();
		expect(at('/')).toBe('overview');
		expect(at('/tunnels/abc')).toBeNull();
	});

	it('заголовок — подпись пункта на языке меню; вне меню пусто', () => {
		const url = new URL('http://r/free-vpn');
		expect(navTitle(menu(freevpn), url)).toBe('freevpn-ru');
		expect(navTitle(buildMenu(NAV_SECTIONS, [freevpn], 'en'), url)).toBe('freevpn-en');
		expect(navTitle(menu(), url)).toBe('');
	});

	it('у пунктов ядра есть подписи на обоих языках', () => {
		for (const lang of ['ru', 'en'] as const) {
			locale.set(lang);
			for (const s of NAV_SECTIONS) {
				expect(s.label()).not.toMatch(/^(nav_|$)/);
				for (const i of s.items) expect(i.label()).not.toMatch(/^(nav_|$)/);
			}
		}
	});
});
