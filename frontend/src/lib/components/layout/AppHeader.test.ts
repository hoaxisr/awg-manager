import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { readable } from 'svelte/store';
import AppHeader from './AppHeader.svelte';
import { locale } from '$lib/i18n';

vi.mock('$app/stores', () => ({
	page: readable({ url: new URL('http://router.local/') }),
}));

const props = {
	authenticated: true,
	onToggleMobileMenu: () => {},
	mobileMenuOpen: false,
	onOpenDrawer: () => {},
	drawerOpen: false,
};

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('AppHeader', () => {
	it('надпись, индикатор, колокольчик и шестерёнка', () => {
		render(AppHeader, { props });
		const brand = screen.getByRole('link', { name: 'AWG MANAGER' });
		expect(brand.getAttribute('href')).toBe('/');
		expect(screen.getByRole('button', { name: 'Уведомления' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Панель настроек' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Меню' })).toBeTruthy();
	});

	it('без входа — только надпись', () => {
		render(AppHeader, { props: { ...props, authenticated: false } });
		expect(screen.getByRole('link', { name: 'AWG MANAGER' })).toBeTruthy();
		expect(screen.queryByRole('button')).toBeNull();
	});

	it('шестерёнка вызывает onOpenDrawer', async () => {
		const onOpenDrawer = vi.fn();
		render(AppHeader, { props: { ...props, onOpenDrawer } });
		await fireEvent.click(screen.getByRole('button', { name: 'Панель настроек' }));
		expect(onOpenDrawer).toHaveBeenCalledTimes(1);
	});

	it('i18n aria-подписи переключаются ru→en', () => {
		render(AppHeader, { props: { ...props, mobileMenuOpen: true } });
		expect(screen.getByRole('button', { name: 'Закрыть меню' })).toBeTruthy();
		locale.set('en');
		flushSync();
		expect(screen.getByRole('button', { name: 'Settings panel' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Close menu' })).toBeTruthy();
	});
});
