// Раздел «Туннели роутера» на странице «Туннели».
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import type { RouterTunnel } from '$lib/api/routerTunnels';

const h = vi.hoisted(() => ({ list: vi.fn() }));
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const state = writable({ data: null as unknown, status: 'loading', error: null as unknown });
	return { tunnels: { subscribe: state.subscribe, set: state.set, refetch: vi.fn() } };
});
vi.mock('$lib/api/routerTunnels', () => ({ listRouterTunnels: h.list }));
vi.mock('$lib/api/coreModules', () => ({ listModules: async () => [], getCatalog: vi.fn() }));
vi.mock('$lib/api/coreSettings', () => ({ getSettings: async () => ({ checks: { url: 'http://check.test/' } }), putChecks: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/tunnels') }) };
});

import { tunnels } from '$lib/stores/tunnels';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { tunnel } from '$lib/test-utils/tunnel';
import RouterSection from '$lib/components/tunnels/sections/RouterSection.svelte';
import Page from './+page.svelte';

const router = (id: string, name: string, over: Partial<RouterTunnel> = {}): RouterTunnel => ({
	id, name, awg: false, endpoint: 'vpn.example.org:51820', state: 'running', ...over,
});
const own = (data: ReturnType<typeof tunnel>[]) =>
	(tunnels as unknown as { set: (v: unknown) => void }).set({ data, status: 'fresh', error: null });
const heading = () => screen.queryByRole('heading', { name: /Туннели роутера/ });
const reread = async () => {
	invalidateResource('router-tunnels');
	await waitFor(() => expect(h.list).toHaveBeenCalled());
};
const search = (v: string) => fireEvent.input(screen.getByRole('searchbox'), { target: { value: v } });

beforeEach(async () => {
	vi.resetAllMocks();
	h.list.mockResolvedValue([]);
	own([tunnel()]);
});

describe('туннели роутера на странице «Туннели»', () => {
	it('туннелей роутера нет — раздела нет', async () => {
		render(Page);
		await reread();
		flushSync();
		expect(screen.getByRole('link', { name: 'WARP' })).toBeTruthy();
		expect(heading()).toBeNull();
	});

	it('есть — раздел с таблицей и подсказка перечитывает без опроса', async () => {
		h.list.mockResolvedValue([router('Wireguard0', 'Офис')]);
		render(Page);
		await reread();
		expect((await screen.findByRole('link', { name: 'Офис' })).getAttribute('href')).toBe('/tunnels/router/Wireguard0');
		h.list.mockResolvedValue([router('Wireguard0', 'Офис'), router('Wireguard3', 'Франция')]);
		invalidateResource('router-tunnels');
		expect(await screen.findByRole('link', { name: 'Франция' })).toBeTruthy();
	});

	it('отказ чтения — в разделе, свои туннели работают', async () => {
		h.list.mockRejectedValue(new Error('роутер молчит'));
		render(Page);
		await reread();
		expect(await screen.findByText(/роутер молчит/)).toBeTruthy();
		expect(heading()).toBeTruthy();
		expect(screen.getByRole('link', { name: 'WARP' })).toBeTruthy();
	});

	// Напрямую: в сторе страницы остаются данные прошлых тестов.
	it('список не прочитан — числа у заголовка нет', () => {
		render(RouterSection, { list: null, error: new Error('x'), query: '', onretry: vi.fn() });
		expect(heading()!.textContent!.trim()).toBe('Туннели роутера');
	});

	it('поиск ищет и по туннелям роутера', async () => {
		h.list.mockResolvedValue([router('Wireguard0', 'Офис')]);
		render(Page);
		await reread();
		await screen.findByRole('link', { name: 'Офис' });
		await search('офис');
		expect(screen.queryByRole('link', { name: 'WARP' })).toBeNull();
		expect(screen.queryByText('Ничего не найдено')).toBeNull();
		await search('warp');
		expect(heading()).toBeNull();
		await search('zzz');
		expect(screen.getByText('Ничего не найдено')).toBeTruthy();
	});

	it('своих нет — раздел роутера и поиск всё равно есть', async () => {
		h.list.mockResolvedValue([router('Wireguard0', 'Офис')]);
		own([]);
		render(Page);
		await reread();
		await screen.findByRole('link', { name: 'Офис' });
		expect(screen.getByRole('searchbox')).toBeTruthy();
	});
});
