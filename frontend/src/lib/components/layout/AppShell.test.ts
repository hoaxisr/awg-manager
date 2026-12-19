import { describe, it, expect, afterEach, vi } from 'vitest';
import { createRawSnippet } from 'svelte';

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
const nav = vi.hoisted(() => ({ after: [] as (() => void)[] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), afterNavigate: (cb: () => void) => nav.after.push(cb) }));

import { fireEvent, render, screen } from '@testing-library/svelte';
import AppShell from './AppShell.svelte';

const children = createRawSnippet(() => ({ render: () => '<p>страница</p>' }));
const props = {
	authenticated: true,
	authDisabled: false,
	currentVersion: '3.0.0',
	isPreRelease: false,
	updateAvailable: false,
	onLogout: () => {},
	onOpenDonate: () => {},
	children,
};

afterEach(() => {
	localStorage.clear();
	nav.after.length = 0;
});

describe('AppShell', () => {
	it('после входа — меню слева и страница', () => {
		render(AppShell, { props });
		expect(screen.getByRole('navigation', { name: 'Главная навигация' })).toBeTruthy();
		expect(screen.getByText('страница')).toBeTruthy();
	});

	it('без входа меню слева не рисуется', () => {
		render(AppShell, { props: { ...props, authenticated: false } });
		expect(screen.queryByRole('navigation', { name: 'Главная навигация' })).toBeNull();
		expect(screen.getByText('страница')).toBeTruthy();
	});

	it('любой переход закрывает мобильное меню и панель', async () => {
		render(AppShell, { props });
		await fireEvent.click(screen.getByRole('button', { name: 'Меню' }));
		expect(screen.getByRole('navigation', { name: 'Главная навигация' }).classList).toContain('mobile-open');
		await fireEvent.click(screen.getByRole('button', { name: 'Панель настроек' }));
		expect(screen.getByRole('navigation', { name: 'Главная навигация' }).classList).not.toContain('mobile-open');
		expect(screen.getByRole('dialog')).toBeTruthy();
		nav.after.forEach((cb) => cb());
		await Promise.resolve();
		expect(screen.getByRole('navigation', { name: 'Главная навигация' }).classList).not.toContain('mobile-open');
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('выход закрывает панель: после нового входа она не открыта', async () => {
		const view = render(AppShell, { props });
		await fireEvent.click(screen.getByRole('button', { name: 'Панель настроек' }));
		expect(screen.getByRole('dialog')).toBeTruthy();
		await view.rerender({ ...props, authenticated: false });
		await view.rerender({ ...props, authenticated: true });
		expect(screen.queryByRole('dialog')).toBeNull();
	});
});
