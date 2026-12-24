import { describe, it, expect, afterEach, vi } from 'vitest';

vi.hoisted(() => {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: (query: string) => ({ matches: false, media: query, addEventListener: () => {}, removeEventListener: () => {} }),
	});
});
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router.local/') }) };
});
const nav = vi.hoisted(() => ({ goto: vi.fn(), afterNavigate: vi.fn() }));
vi.mock('$app/navigation', () => nav);

import { render, screen, fireEvent } from '@testing-library/svelte';
import { locale } from '$lib/i18n';
import AppDrawer from './AppDrawer.svelte';

const props = {
	open: true,
	onClose: () => {},
	authDisabled: false,
	currentVersion: '3.0.0',
	isPreRelease: false,
	onOpenDonate: () => {},
};

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('AppDrawer', () => {
	it('выбор «Тёмная» ставит data-theme=dark', async () => {
		render(AppDrawer, { props });
		await fireEvent.change(screen.getByRole('combobox', { name: 'Тема' }), { target: { value: 'dark' } });
		expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
		await fireEvent.change(screen.getByRole('combobox', { name: 'Тема' }), { target: { value: 'light' } });
		expect(document.documentElement.getAttribute('data-theme')).toBe('light');
	});

	it('нет «Выйти» при authDisabled', () => {
		const { unmount } = render(AppDrawer, { props });
		expect(screen.getByRole('button', { name: 'Выйти' })).toBeTruthy();
		unmount();
		render(AppDrawer, { props: { ...props, authDisabled: true } });
		expect(screen.queryByRole('button', { name: 'Выйти' })).toBeNull();
	});

	it('«Выйти» — переход: его видит beforeNavigate страницы', async () => {
		const onClose = vi.fn();
		render(AppDrawer, { props: { ...props, onClose } });
		await fireEvent.click(screen.getByRole('button', { name: 'Выйти' }));
		expect(nav.goto).toHaveBeenCalledExactlyOnceWith('/logout');
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('ссылка на условия, терминала нет (он в меню), донат вызывает onOpenDonate', async () => {
		const onOpenDonate = vi.fn();
		const onClose = vi.fn();
		render(AppDrawer, { props: { ...props, onOpenDonate, onClose } });
		expect(screen.getAllByRole('link')).toHaveLength(1);
		expect(screen.getByRole('link', { name: 'Справка и условия' }).getAttribute('href')).toBe('/terms');
		await fireEvent.click(screen.getByRole('button', { name: 'Поддержать проект' }));
		expect(onOpenDonate).toHaveBeenCalledTimes(1);
		await fireEvent.click(screen.getByRole('link', { name: 'Справка и условия' }));
		expect(onClose).toHaveBeenCalled();
	});

	it('версия показана', () => {
		render(AppDrawer, { props });
		expect(screen.getByText('v3.0.0')).toBeTruthy();
	});

	it('язык переключается', async () => {
		render(AppDrawer, { props });
		await fireEvent.click(screen.getByRole('button', { name: 'English' }));
		expect(locale.current).toBe('en');
	});
});
