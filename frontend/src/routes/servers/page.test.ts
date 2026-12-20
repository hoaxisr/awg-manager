// Раздел «Серверы»: четыре страницы вместо одной с рельсом. Голый /servers —
// на WireGuard; у каждой страницы скелетон, пока данных нет, и EmptyState на ошибке.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { isRedirect } from '@sveltejs/kit';
import { tick, type Component } from 'svelte';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { m } from '$lib/i18n';
import type { PollingState } from '$lib/stores/polling';
import type { ServersSnapshot } from '$lib/stores/servers';
import type { ManagedServer, WireguardServer } from '$lib/types';

// Любой метод api по умолчанию висит: страница остаётся в загрузке.
const api = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return new Proxy(fns, {
		get: (t, k: string) => (t[k] ??= vi.fn(() => new Promise(() => {}))),
	});
});
vi.mock('$lib/api/client', () => ({ api }));

const stores = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const page = writable({ url: new URL('http://router/servers/external') });
	const empty = { data: null, status: 'idle', error: null, lastFetchedAt: 0, consecutiveFailures: 0 };
	const serversState = writable<unknown>(empty);
	const servers = {
		subscribe: serversState.subscribe,
		refetch: async () => {},
		invalidate: () => {},
		applyMutationResponse: () => {},
		peek: () => null,
	};
	const systemInfo = { ...servers, subscribe: writable<unknown>(empty).subscribe };
	return { page, serversState, servers, systemInfo, empty };
});
vi.mock('$app/stores', () => ({ page: stores.page }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/stores/servers', () => ({ servers: stores.servers }));
vi.mock('$lib/stores/system', () => ({ systemInfo: stores.systemInfo }));

import { load as serversLoad } from './+page';
import { load as diagnosticsLoad } from '../diagnostics/+page';
import Wireguard from './wireguard/+page.svelte';
import Vless from './vless/+page.svelte';
import Telegram from './telegram/+page.svelte';
import External from './external/+page.svelte';

function redirectOf(fn: () => unknown): unknown {
	try {
		void fn();
	} catch (e) {
		return isRedirect(e) ? { status: e.status, location: e.location } : e;
	}
	return undefined;
}

function serversState(s: Partial<PollingState<ServersSnapshot>>) {
	stores.serversState.set({ ...stores.empty, ...s });
}

const skeleton = (c: HTMLElement) => c.querySelector('.skeleton');

beforeEach(() => {
	for (const k of Object.keys(api)) delete (api as Record<string, unknown>)[k];
	serversState({});
	stores.page.set({ url: new URL('http://router/servers/external') });
});

afterEach(() => cleanup());

describe('адреса раздела', () => {
	it('/servers — 307 на /servers/wireguard', () => {
		const url = new URL('http://router/servers');
		expect(redirectOf(() => serversLoad({ url } as Parameters<typeof serversLoad>[0]))).toEqual({
			status: 307,
			location: '/servers/wireguard',
		});
	});

	it('?tab=warpscout в «Инструментах» по-прежнему — на /free-vpn', () => {
		const url = new URL('http://router/diagnostics?tab=warpscout');
		expect(redirectOf(() => diagnosticsLoad({ url } as Parameters<typeof diagnosticsLoad>[0]))).toEqual({
			status: 307,
			location: '/free-vpn',
		});
	});
});

describe('WireGuard', () => {
	it('скелетон, пока стор servers грузится', () => {
		serversState({ status: 'loading' });
		const { container } = render(Wireguard);
		expect(skeleton(container)).not.toBeNull();
		expect(screen.queryByText(m.servers_page_load_error())).toBeNull();
	});

	it('ошибка без данных — EmptyState с текстом ошибки', () => {
		serversState({ status: 'error', error: 'servers 500' });
		const { container } = render(Wireguard);
		expect(screen.getByText(m.servers_page_load_error())).toBeTruthy();
		expect(screen.getByText('servers 500')).toBeTruthy();
		expect(skeleton(container)).toBeNull();
	});

	it('серверов нет — пустое состояние (кнопка «Добавить сервер» — в шапке)', () => {
		serversState({ status: 'fresh', data: { servers: [], managed: [], managedStats: {} } });
		render(Wireguard);
		expect(screen.getByText(m.servers_page_empty_title())).toBeTruthy();
		expect(screen.getByText(m.servers_page_empty_desc())).toBeTruthy();
	});

	it('дубликат id системного сервера не роняет страницу', () => {
		const dup: WireguardServer = {
			id: 'Wireguard1',
			interfaceName: 'Wireguard1',
			description: 'VPN',
			status: 'up',
			connected: true,
			mtu: 1420,
			address: '10.8.0.1',
			mask: '255.255.255.0',
			publicKey: 'pub',
			listenPort: 51820,
			peers: [],
		};
		serversState({ status: 'fresh', data: { servers: [dup, dup], managed: [], managedStats: {} } });
		expect(() => render(Wireguard)).not.toThrow();
		expect(screen.queryByText(m.servers_page_empty_title())).toBeNull();
	});

	it('дубликат interfaceName managed-сервера не роняет страницу', () => {
		const dup: ManagedServer = {
			interfaceName: 'Wireguard5',
			description: 'Home',
			address: '10.9.0.1',
			mask: '255.255.255.0',
			listenPort: 51821,
			policy: '',
			peers: [],
		};
		serversState({ status: 'fresh', data: { servers: [], managed: [dup, dup], managedStats: {} } });
		expect(() => render(Wireguard)).not.toThrow();
		expect(screen.queryByText(m.servers_page_empty_title())).toBeNull();
	});

	it('грузит настройки входящих и сегменты LAN, но не VLESS/Telegram/диспетчер', () => {
		render(Wireguard);
		expect(api.singboxRouterGetSettings).toHaveBeenCalled();
		expect(api.listManagedLANSegments).toHaveBeenCalled();
		// Обращение через прокси создало бы метод — смотрим ключи цели.
		expect(Object.keys(api)).not.toContain('getXrayServerStatus');
		expect(Object.keys(api)).not.toContain('getTgWebProxyStatus');
		expect(Object.keys(api)).not.toContain('getDispatcherConfig');
	});
});

type StatusMethod = 'getXrayServerStatus' | 'getTgWebProxyStatus' | 'getDispatcherConfig';
const STATUS_PAGES: [string, Component, StatusMethod][] = [
	['VLESS', Vless, 'getXrayServerStatus'],
	['Telegram', Telegram, 'getTgWebProxyStatus'],
	['Внешний доступ', External, 'getDispatcherConfig'],
];

describe.each(STATUS_PAGES)('%s', (_name, Page, method) => {
	it('скелетон, пока статус грузится', () => {
		const { container } = render(Page);
		expect(skeleton(container)).not.toBeNull();
		expect(api[method]).toHaveBeenCalled();
	});

	it('ошибка загрузки — EmptyState с текстом ошибки', async () => {
		api[method] = vi.fn().mockRejectedValue(new Error('status 502'));
		const { container } = render(Page);
		await waitFor(() => expect(screen.getByText('status 502')).toBeTruthy());
		expect(screen.getByText(m.servers_page_load_error())).toBeTruthy();
		expect(skeleton(container)).toBeNull();
	});
});

describe('Внешний доступ: диспетчер', () => {
	const subtitle = () => screen.queryByText(m.servers_cdn_subtitle());

	it('остановлен и без маршрутов — раздела нет, мастер есть', async () => {
		api.getDispatcherConfig = vi.fn().mockResolvedValue({ running: false, routes: [] });
		render(External);
		await waitFor(() => expect(screen.getByRole('button', { name: m.servers_ext_lbl_wizard_button() })).toBeTruthy());
		expect(subtitle()).toBeNull();
	});

	it('?focus=dispatcher — раздел виден', async () => {
		api.getDispatcherConfig = vi.fn().mockResolvedValue({ running: false, routes: [] });
		stores.page.set({ url: new URL('http://router/servers/external?focus=dispatcher') });
		render(External);
		await waitFor(() => expect(subtitle()).not.toBeNull());
	});

	it('запущен — раздел виден без focus', async () => {
		api.getDispatcherConfig = vi.fn().mockResolvedValue({ running: true, routes: [] });
		render(External);
		await waitFor(() => expect(subtitle()).not.toBeNull());
	});

	it('показанный раздел не пропадает, когда диспетчер остановили', async () => {
		api.getDispatcherConfig = vi.fn().mockResolvedValue({ running: true, routes: [] });
		render(External);
		await waitFor(() => expect(subtitle()).not.toBeNull());
		// Перечитывание отдаёт управляемый промис: дождаться его, затем tick() —
		// к этому моменту IngressData уже присвоил running:false и DOM обновлён.
		let resolveReload!: (v: unknown) => void;
		const reload = vi.fn(() => new Promise((r) => (resolveReload = r)));
		api.getDispatcherConfig = reload;
		invalidateResource('servers.ingress');
		await waitFor(() => expect(reload).toHaveBeenCalledTimes(1));
		resolveReload({ running: false, routes: [] });
		await reload.mock.results[0].value;
		await tick();
		expect(subtitle()).not.toBeNull();
	});
});
