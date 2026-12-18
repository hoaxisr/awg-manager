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
	localStorage.clear();
	navCollapsed.set(false);
	availability.store?.set('available');
});

describe('AppSidebar', () => {
	it('рисует шесть разделов и пункты по-русски и по-английски', () => {
		render(AppSidebar, { props });
		for (const t of ['Состояние', 'Интернет', 'Серверы', 'Домашняя сеть', 'Сетевые правила', 'Управление']) {
			expect(screen.getByText(t)).toBeTruthy();
		}
		expect(screen.getByRole('link', { name: 'Туннели' })).toBeTruthy();
		locale.set('en');
		flushSync();
		expect(screen.getByText('Network rules')).toBeTruthy();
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

	it('точка обновления на пункте «Обновления и компоненты»', () => {
		render(AppSidebar, { props: { ...props, updateAvailable: true } });
		const link = screen.getByRole('link', { name: /Обновления и компоненты/ });
		expect(link.querySelector('[data-update-dot]')).toBeTruthy();
		expect(document.querySelectorAll('[data-update-dot]')).toHaveLength(1);
	});

	it('мобильное: клик по пункту и Esc вызывают onCloseMobile', async () => {
		const onCloseMobile = vi.fn();
		render(AppSidebar, { props: { ...props, mobileOpen: true, onCloseMobile } });
		await fireEvent.click(screen.getByRole('link', { name: 'Туннели' }));
		expect(onCloseMobile).toHaveBeenCalledTimes(1);
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onCloseMobile).toHaveBeenCalledTimes(2);
	});

	it('«Подписки» ведёт на /subscriptions и скрыта, когда недоступна', () => {
		render(AppSidebar, { props });
		expect(screen.getByRole('link', { name: 'Подписки' }).getAttribute('href')).toBe('/subscriptions');
		availability.store?.set('firc');
		flushSync();
		expect(screen.queryByRole('link', { name: 'Подписки' })).toBeNull();
		availability.store?.set('not-installed');
		flushSync();
		expect(screen.queryByRole('link', { name: 'Подписки' })).toBeNull();
	});

	it('«Подписки» видна, пока доступность грузится', () => {
		availability.store?.set('loading');
		render(AppSidebar, { props });
		expect(screen.getByRole('link', { name: 'Подписки' })).toBeTruthy();
	});
});
