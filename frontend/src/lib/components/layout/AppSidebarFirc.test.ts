import { get } from 'svelte/store';
import { fircStatus } from '$lib/stores/firc';
vi.mock('./navIndicators', async () => ({ indicators: (await import('svelte/store')).readable({}) }));
import { describe, it, expect, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import { writable } from 'svelte/store';

const page = vi.hoisted(() => ({ url: new URL('http://router.local/settings') }));
vi.mock('$app/stores', () => ({ page: writable(page) }));

const getStatus = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/client', () => ({ api: { fircGetStatus: getStatus } }));
vi.mock('$lib/stores/singboxRouter', async () => {
	const { writable } = await import('svelte/store');
	return { singboxRouter: { settings: writable(null) } };
});
vi.mock('$lib/stores/singbox', async () => {
	const { writable } = await import('svelte/store');
	return { singboxStatus: writable({ data: { installed: true, running: false }, status: 'ready', lastFetchedAt: 1 }) };
});
vi.mock('$lib/stores/subscriptions', async () => {
	const { writable } = await import('svelte/store');
	return { subscriptionsStore: writable({ data: [], status: 'ready', lastFetchedAt: 1 }) };
});

import AppSidebar from './AppSidebar.svelte';
import { invalidateResource } from '$lib/stores/storeRegistry';

describe('AppSidebar: статус firc на любой странице', () => {
	it('сам запрашивает статус; selected сохраняет «Подписки»', async () => {
		let resolve!: (v: unknown) => void;
		getStatus.mockReturnValue(new Promise((r) => (resolve = r)));
		render(AppSidebar, { props: { mobileOpen: false, onCloseMobile: () => {}, updateAvailable: false } });
		expect(getStatus).toHaveBeenCalledTimes(1);
		expect(screen.getByRole('link', { name: 'Подписки' })).toBeTruthy();
		resolve({ selected: true, state: 'ready' });
		await waitFor(() => expect(get(fircStatus)?.selected).toBe(true));
		expect(screen.getByRole('link', { name: 'Подписки' })).toBeTruthy();
	});

	it('подсказка firc — статус запрашивается повторно', async () => {
		getStatus.mockReset();
		getStatus.mockResolvedValue({ selected: false, state: 'ready' });
		render(AppSidebar, { props: { mobileOpen: false, onCloseMobile: () => {}, updateAvailable: false } });
		await waitFor(() => expect(getStatus).toHaveBeenCalledTimes(1));
		invalidateResource('firc');
		await waitFor(() => expect(getStatus).toHaveBeenCalledTimes(2));
	});
});
