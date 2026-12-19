import { preferences, defaults } from './navPreferences';
vi.mock('./navIndicators', async () => ({ indicators: (await import('svelte/store')).readable({}) }));
import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { writable } from 'svelte/store';
import { locale } from '$lib/i18n';

const page = vi.hoisted(() => ({ url: new URL('http://router.local/routing?tab=firc') }));
vi.mock('$app/stores', () => ({ page: writable(page) }));

const availability = vi.hoisted(() => ({ store: null as null | { set: (v: string) => void } }));
vi.mock('$lib/stores/subscriptionsAvailability', async () => {
	const { writable } = await import('svelte/store');
	const store = writable('available');
	availability.store = store;
	return { subscriptionsAvailable: store };
});

vi.mock('$lib/stores/firc', () => ({ watchFircStatus: () => () => {} }));

import AppSidebar from './AppSidebar.svelte';
import { navCollapsed } from '$lib/stores/navCollapsed';

const props = { mobileOpen: false, onCloseMobile: () => {}, updateAvailable: false };

afterEach(() => {
	locale.set('ru');
	preferences.set(defaults());
	localStorage.clear();
	navCollapsed.set(false);
	availability.store?.set('available');
});

describe('AppSidebar', () => {
	it('рисует семь разделов и пункты по-русски и по-английски', () => {
		render(AppSidebar, { props });
		for (const t of [
			'Состояние',
			'VPN-подключения',
			'Маршрутизация',
			'Устройства и доступ',
			'Серверы',
			'Инструменты',
			'Управление',
		]) {
			expect(screen.getByText(t)).toBeTruthy();
		}
		expect(screen.getByRole('link', { name: 'Туннели' })).toBeTruthy();
		locale.set('en');
		flushSync();
		expect(screen.getByText('Routing')).toBeTruthy();
		expect(screen.getByRole('link', { name: 'Tunnels' })).toBeTruthy();
	});

	it('подсвечивает пункт текущего URL', () => {
		render(AppSidebar, { props });
		const current = screen.getAllByRole('link').filter((a) => a.getAttribute('aria-current') === 'page');
		expect(current.map((a) => a.textContent?.trim())).toEqual(['AWGM Route']);
	});

	it('сворачивается и запоминает', async () => {
		const first = render(AppSidebar, { props });
		await fireEvent.click(screen.getByRole('button', { name: /Скрыть меню/ }));
		expect(screen.queryByText('Туннели')).toBeNull();
		expect(localStorage.getItem('awg-manager-nav-collapsed')).toBe('1');
		first.unmount();
		render(AppSidebar, { props });
		expect(screen.queryByText('Туннели')).toBeNull();
		expect(screen.getByRole('button', { name: /Показать меню/ })).toBeTruthy();
	});

	it('точка обновления на пункте «Обновления», когда раздел раскрыт', async () => {
		render(AppSidebar, { props: { ...props, updateAvailable: true } });
		await fireEvent.click(screen.getByText('Управление'));
		const link = screen.getByRole('link', { name: 'Обновления' });
		expect(link.querySelector('[data-update-dot]')).toBeTruthy();
		expect(document.querySelectorAll('[data-update-dot]')).toHaveLength(1);
	});

	it('мобильное: закрытие после навигации выполняет AppShell, Esc закрывает сразу', async () => {
		const onCloseMobile = vi.fn();
		render(AppSidebar, { props: { ...props, mobileOpen: true, onCloseMobile } });
		await fireEvent.click(screen.getByRole('link', { name: 'Туннели' }));
		expect(onCloseMobile).not.toHaveBeenCalled();
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onCloseMobile).toHaveBeenCalledTimes(1);
	});

	it('«Подписки» ведёт на /subscriptions и видна при недоступности', () => {
		render(AppSidebar, { props });
		expect(screen.getByRole('link', { name: 'Подписки' }).getAttribute('href')).toBe('/subscriptions');
		availability.store?.set('firc');
		flushSync();
		expect(screen.queryByRole('link', { name: 'Подписки' })).toBeTruthy();
		availability.store?.set('not-installed');
		flushSync();
		expect(screen.queryByRole('link', { name: 'Подписки' })).toBeTruthy();
	});

	it('«Подписки» видна, пока доступность грузится', () => {
		availability.store?.set('loading');
		render(AppSidebar, { props });
		expect(screen.getByRole('link', { name: 'Подписки' })).toBeTruthy();
	});
});

describe('personal navigation', () => {
	it('filters temporarily and toggles favorites without navigation', async () => {
		const { container } = render(AppSidebar, { props });
		const input = screen.getByRole('searchbox');
		await fireEvent.input(input, { target: { value: 'mtproto' } });
		expect(container.querySelectorAll('a')).toHaveLength(1);
		await fireEvent.click(screen.getByRole('button', { name: /В избранное · Telegram/ }));
		expect(container.querySelectorAll('a')).toHaveLength(1);
		await fireEvent.keyDown(input, { key: 'Escape' });
		expect(screen.getByText('Избранное')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /Убрать из избранного · Telegram/ }));
		expect(screen.queryByText('Избранное')).toBeNull();
		await fireEvent.input(input, { target: { value: 'zzz999' } });
		expect(container.querySelectorAll('a')).toHaveLength(0);
	});
	it('opens search with slash, respects text fields, navigates the result list', async () => {
		const { container } = render(AppSidebar, { props });
		const search = screen.getByRole('searchbox');
		await fireEvent.keyDown(document.body, { key: '/' });
		expect(document.activeElement).toBe(search);
		expect(await fireEvent.keyDown(search, { key: '/' })).toBe(true);
		await fireEvent.input(search, { target: { value: 'fakeip' } });
		await fireEvent.keyDown(search, { key: 'ArrowDown' });
		expect(container.querySelector('.focusrow a')).toBe(container.querySelector('a'));
	});
	it('opens a compact flyout and restores focus on Escape', async () => {
		navCollapsed.set(true);
		render(AppSidebar, { props });
		const group = screen.getByRole('button', { name: 'Серверы' });
		await fireEvent.click(group);
		expect(screen.getAllByRole('link')).toHaveLength(4);
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(document.activeElement).toBe(group);
		expect(screen.queryByRole('link')).toBeNull();
	});
});

describe('layout editor', () => {
	it('moves an entry only on Apply and returns focus on close', async () => {
		const { container } = render(AppSidebar, { props });
		const edit = screen.getByRole('button', { name: 'Настроить меню' });
		await fireEvent.click(edit);
		const select = screen.getByRole('combobox', { name: 'Туннели' });
		await fireEvent.change(select, { target: { value: 'tools' } });
		expect(container.querySelector('nav a[href="/tunnels"]')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Отмена' }));
		expect(document.activeElement).toBe(edit);
		await fireEvent.click(edit);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Туннели' }), { target: { value: 'tools' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Применить' }));
		expect(container.querySelector('nav a[href="/tunnels"]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Инструменты' }));
		expect(container.querySelector('nav a[href="/tunnels"]')).toBeTruthy();
	});
});
