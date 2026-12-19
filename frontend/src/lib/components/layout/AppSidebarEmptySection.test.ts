vi.mock('./navIndicators', async () => ({ indicators: (await import('svelte/store')).readable({}) }));
import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { writable } from 'svelte/store';
import { navCollapsed } from '$lib/stores/navCollapsed';

const page = vi.hoisted(() => ({ url: new URL('http://router.local/tunnels') }));
vi.mock('$app/stores', () => ({ page: writable(page) }));
vi.mock('$lib/stores/subscriptionsAvailability', async () => {
	const { writable } = await import('svelte/store');
	return { subscriptionsAvailable: writable('not-installed') };
});
vi.mock('$lib/stores/firc', () => ({ watchFircStatus: () => () => {} }));
vi.mock('./navMenu', async (orig) => ({
	...(await orig<typeof import('./navMenu')>()),
	NAV_SECTIONS: [
		{ id: 'a', label: () => 'Пустой раздел', icon: 'globe', items: [] },
		{
			id: 'b',
			label: () => 'Живой раздел',
			icon: 'stat',
			items: [{ id: 'overview', label: () => 'Виден', href: '/y' }],
		},
	],
}));

import AppSidebar from './AppSidebar.svelte';

const props = { mobileOpen: false, onCloseMobile: () => {}, updateAvailable: false };

afterEach(() => navCollapsed.set(false));

describe('AppSidebar: раздел без видимых пунктов', () => {
	it('не рисуется в полном меню', () => {
		render(AppSidebar, { props });
		expect(screen.queryByText('Пустой раздел')).toBeNull();
		expect(screen.getByText('Живой раздел')).toBeTruthy();
	});

	it('не рисуется и в свёрнутом: нет ссылки без пунктов', () => {
		navCollapsed.set(true);
		render(AppSidebar, { props });
		expect(screen.queryByRole('button', { name: 'Пустой раздел' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Живой раздел' })).toBeTruthy();
	});
});
