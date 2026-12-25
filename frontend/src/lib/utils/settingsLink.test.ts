import { describe, it, expect, vi } from 'vitest';
import { DOWNLOAD_SETTINGS_HREF } from './downloadError';
import {
	LOGGING_SETTINGS_HREF,
	UPDATES_HREF,
	legacySettingsHref,
	resolveSettingsLink,
	revealSettingsTarget,
	settingsTabHref,
	type SettingsLink,
} from './settingsLink';

const resolve = (href: string) => resolveSettingsLink(new URL(href, 'http://router:2222'));
const TOKEN = '0123456789abcdef0123456789abcdef';

describe('resolveSettingsLink', () => {
	it.each<[string, SettingsLink]>([
		['/settings#logging', { tab: 'logs', anchor: 'logging' }],
		[`/settings#listen-confirm=${TOKEN}`, { tab: 'access', listenConfirm: TOKEN }],
		// Ссылка, открытая поверх уже выбранной вкладки, важнее неё.
		['/settings?tab=access#logging', { tab: 'logs', anchor: 'logging' }],
		[`/settings?tab=system#listen-confirm=${TOKEN}`, { tab: 'access', listenConfirm: TOKEN }],
	])('%s', (href, expected) => {
		expect(resolve(href)).toEqual(expected);
	});

	it.each(['/settings', '/settings?tab=logs', '/settings#nope', '/settings#listen-confirm=zz'])(
		'%s — не глубокая ссылка',
		(href) => {
			expect(resolve(href)).toBeNull();
		},
	);

	it('ссылки, которые панель ставит сама, разбираются', () => {
		expect(DOWNLOAD_SETTINGS_HREF).toBe('/updates');
		expect(resolve(LOGGING_SETTINGS_HREF)?.anchor).toBe('logging');
	});

	it('адрес вкладки сам глубокой ссылкой не считается', () => {
		expect(settingsTabHref('general')).toBe('/settings');
		expect(resolve(settingsTabHref('logs'))).toBeNull();
	});
});

describe('legacySettingsHref', () => {
	const legacy = (href: string) => legacySettingsHref(new URL(href, 'http://router:2222'));

	it.each([
		'/settings?tab=updates',
		'/settings?tab=components',
		'/settings#awgm-update',
		'/settings#downloads',
		'/settings?highlight=downloads',
		'/settings?highlight=downloads#downloads',
	])('%s → страница обновлений', (href) => {
		expect(legacy(href)).toBe(UPDATES_HREF);
	});

	it.each(['/settings', '/settings?tab=access', '/settings#logging', '/tunnels?tab=updates'])('%s — нынешний адрес', (href) => {
		expect(legacy(href)).toBeNull();
	});
});

describe('revealSettingsTarget', () => {
	it('прокручивает и подсвечивает блок; без блока молчит', () => {
		document.body.innerHTML = '<div id="logging"><span></span></div>';
		const el = document.getElementById('logging')!;
		el.scrollIntoView = vi.fn();
		revealSettingsTarget('logging');
		expect(el.scrollIntoView).toHaveBeenCalledOnce();
		expect(el.classList.contains('highlighted')).toBe(true);
		// Анимация потомка всплывает, но подсветку не гасит.
		el.querySelector('span')!.dispatchEvent(new Event('animationend', { bubbles: true }));
		expect(el.classList.contains('highlighted')).toBe(true);
		el.dispatchEvent(new Event('animationend'));
		expect(el.classList.contains('highlighted')).toBe(false);
		expect(() => revealSettingsTarget('absent')).not.toThrow();
	});
});
