import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { writable } from 'svelte/store';
import type { ModuleRow } from '$lib/api/coreModules';
import { locale } from '$lib/i18n';

const page = vi.hoisted(() => ({ url: new URL('http://router.local/engine/shoes/rule') }));
vi.mock('$app/stores', () => ({ page: writable(page) }));

const listModules = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/coreModules', () => ({ listModules }));

import AppSidebar from './AppSidebar.svelte';
import { navCollapsed } from '$lib/stores/navCollapsed';
import { modules } from '$lib/stores/modules';
import { invalidateResource } from '$lib/stores/storeRegistry';

const rows: ModuleRow[] = [
	{
		name: 'shoes',
		state: 'running',
		menu: [{ section: 'rules', id: 'engine', href: '/engine/shoes', label: { ru: 'Маршрутизация', en: 'Routing' }, order: 10 }],
	} as ModuleRow,
];
const props = { mobileOpen: false, onCloseMobile: () => {} };
const engine = () => screen.queryByRole('link', { name: 'Маршрутизация' });

listModules.mockResolvedValue(rows);

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
	navCollapsed.set(false);
	listModules.mockReset();
	listModules.mockResolvedValue(rows);
	modules.applyMutationResponse([]);
});

describe('AppSidebar', () => {
	it('до ответа — разделы ядра, после — и пункты компонентов; язык меняется сразу', async () => {
		render(AppSidebar, { props });
		for (const t of ['Состояние', 'Интернет', 'Сетевые правила', 'Управление']) expect(screen.getByText(t)).toBeTruthy();
		for (const t of ['Серверы', 'Домашняя сеть']) expect(screen.queryByText(t)).toBeNull();
		expect(engine()).toBeNull();
		await waitFor(() => expect(engine()).toBeTruthy());
		locale.set('en');
		flushSync();
		expect(screen.getByText('Network rules')).toBeTruthy();
		expect(screen.getByRole('link', { name: 'Routing' })).toBeTruthy();
	});

	it('подсвечивает пункт текущего URL', async () => {
		render(AppSidebar, { props });
		await waitFor(() => expect(engine()).toBeTruthy());
		const current = screen.getAllByRole('link').filter((a) => a.getAttribute('aria-current') === 'page');
		expect(current).toEqual([engine()]);
	});

	it('перечитывает по подсказке modules; отказ пункты не убирает', async () => {
		render(AppSidebar, { props });
		await waitFor(() => expect(engine()).toBeTruthy());
		listModules.mockRejectedValue(new Error('нет'));
		invalidateResource('modules');
		await waitFor(() => expect(listModules).toHaveBeenCalledTimes(2));
		await new Promise((r) => setTimeout(r));
		expect(engine()).toBeTruthy();
		listModules.mockResolvedValue([]);
		invalidateResource('modules');
		await waitFor(() => expect(engine()).toBeNull());
	});

	it('сворачивается и запоминает', async () => {
		const first = render(AppSidebar, { props });
		await fireEvent.click(screen.getByRole('button', { name: /Скрыть меню/ }));
		expect(screen.queryByText('Туннели')).toBeNull();
		expect(screen.getByRole('link', { name: 'Управление' }).getAttribute('href')).toBe('/settings');
		expect(screen.queryByRole('link', { name: 'Серверы' })).toBeNull();
		expect(localStorage.getItem('awg-manager-nav-collapsed')).toBe('1');
		first.unmount();
		render(AppSidebar, { props });
		expect(screen.queryByText('Туннели')).toBeNull();
		expect(screen.getByRole('button', { name: /Показать меню/ })).toBeTruthy();
	});

	it('мобильное: клик по пункту и Esc вызывают onCloseMobile', async () => {
		const onCloseMobile = vi.fn();
		render(AppSidebar, { props: { ...props, mobileOpen: true, onCloseMobile } });
		await fireEvent.click(screen.getByRole('link', { name: 'Туннели' }));
		expect(onCloseMobile).toHaveBeenCalledTimes(1);
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onCloseMobile).toHaveBeenCalledTimes(2);
	});
});
