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
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

import { render, screen } from '@testing-library/svelte';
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

afterEach(() => localStorage.clear());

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
});
