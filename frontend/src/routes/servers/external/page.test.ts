// Страница «Внешний доступ»: KeenDNS виден всегда, разведка — один раз за
// открытие, «Добавить» — мастер, диспетчер — по состоянию или «к диспетчеру».
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';
import type { CDNDispatcherConfig } from '$lib/types';
import { config, reality, status } from '$lib/components/servers/vless/vlessFixtures.test-util';
import { tgConfig, tgStatus } from '$lib/components/servers/telegram/tgFixtures.test-util';

const api = vi.hoisted(() => ({
	getXrayServerStatus: vi.fn(),
	getTgWebProxyStatus: vi.fn(),
	getDispatcherConfig: vi.fn(),
	getWizardKeenDNS: vi.fn(),
	keenDnsCloud: vi.fn(),
	getXrayServerConfig: vi.fn(),
	getXrayTuning: vi.fn(),
	getXrayReality: vi.fn(),
	getTgWebProxyConfig: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
const nav = vi.hoisted(() => ({ goto: vi.fn() }));
vi.mock('$app/navigation', () => nav);
const pg = vi.hoisted(() => ({ store: null as unknown as import('svelte/store').Writable<{ url: URL }> }));
vi.mock('$app/stores', async () => {
	const { writable: w } = await import('svelte/store');
	pg.store = w({ url: new URL('http://router/servers/external') });
	return { page: pg.store };
});
const h = vi.hoisted(() => ({ wizard: null as Record<string, unknown> | null }));
vi.mock('$lib/components/servers/external-access/ExternalAccessWizard.svelte', () => ({
	default: (_a: unknown, props: Record<string, unknown>) => {
		h.wizard = props;
	},
}));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import Page from './+page.svelte';

function dispatcher(over: Partial<CDNDispatcherConfig> = {}): CDNDispatcherConfig {
	return { enabled: false, running: false, listen_addr: ':9009', xray_target: '', tg_target: '', routes: [], default_action: '404', ...over };
}

const dispatcherTitle = () => screen.queryByRole('heading', { name: new RegExp(m.servers_ext_lbl_dispatcher_rail_title()) });

beforeEach(() => {
	vi.clearAllMocks();
	h.wizard = null;
	pg.store.set({ url: new URL('http://router/servers/external') });
	api.getXrayServerStatus.mockResolvedValue(status());
	api.getTgWebProxyStatus.mockResolvedValue(tgStatus());
	api.getDispatcherConfig.mockResolvedValue(dispatcher());
	api.getWizardKeenDNS.mockResolvedValue({ state: 'ready', enabled: true, domain: 'home.keenetic.pro', mode: 'direct', cert_ok: false, publications: [], wan_ip_private: false });
	api.keenDnsCloud.mockResolvedValue({ enabled: false, interface: '', status: { enabled: false, active: false, addresses: 0 }, candidates: [] });
	api.getXrayServerConfig.mockResolvedValue(config());
	api.getXrayTuning.mockResolvedValue(null);
	api.getXrayReality.mockResolvedValue(reality());
	api.getTgWebProxyConfig.mockResolvedValue(tgConfig());
});
afterEach(() => cleanup());

describe('/servers/external', () => {
	it('разведка KeenDNS — один запрос за открытие, SSE её не повторяет', async () => {
		render(Page);
		expect(await screen.findByText('home.keenetic.pro')).toBeTruthy();
		invalidateResource('servers.ingress');
		await waitFor(() => expect(api.getXrayServerStatus).toHaveBeenCalledTimes(2));
		expect(api.getWizardKeenDNS).toHaveBeenCalledTimes(1);
	});

	it('xray и Telegram не установлены — KeenDNS виден, в таблице плашки', async () => {
		api.getXrayServerStatus.mockResolvedValue(status({ installed: false }));
		api.getTgWebProxyStatus.mockResolvedValue(tgStatus({ installed: false }));
		render(Page);
		expect(await screen.findByText(m.servers_vless_not_installed_desc())).toBeTruthy();
		expect(screen.getByText(m.servers_tg_not_installed_desc())).toBeTruthy();
		expect(screen.getByRole('heading', { name: 'KeenDNS' })).toBeTruthy();
		expect(await screen.findByText('home.keenetic.pro')).toBeTruthy();
	});

	it('запрос xray упал — плашка с причиной, без исключения', async () => {
		api.getXrayServerStatus.mockRejectedValue(new Error('xray 502'));
		render(Page);
		expect(await screen.findByText('xray 502')).toBeTruthy();
		expect(screen.getByRole('heading', { name: 'KeenDNS' })).toBeTruthy();
	});

	it('перечитывание статуса упало — прежние строки остаются, причина видна', async () => {
		render(Page);
		await waitFor(() => expect(screen.getAllByRole('row').length).toBeGreaterThan(1));
		const rows = screen.getAllByRole('row').length;
		api.getXrayServerStatus.mockRejectedValue(new Error('xray 502'));
		api.getTgWebProxyStatus.mockRejectedValue(new Error('tg 502'));
		invalidateResource('servers.ingress');
		expect(await screen.findByText('xray 502')).toBeTruthy();
		expect(screen.getByText('tg 502')).toBeTruthy();
		expect(screen.getAllByRole('row').length).toBe(rows);
	});

	it('«Добавить» открывает мастер', async () => {
		render(Page);
		await waitFor(() => expect(h.wizard).not.toBeNull());
		expect(h.wizard!.open).toBe(false);
		await fireEvent.click(await screen.findByRole('button', { name: m.common_add() }));
		await waitFor(() => expect(h.wizard!.open).toBe(true));
	});

	it('диспетчер остановлен и пуст — раздела нет', async () => {
		render(Page);
		await waitFor(() => expect(api.getDispatcherConfig).toHaveBeenCalled());
		await screen.findByText('home.keenetic.pro');
		expect(dispatcherTitle()).toBeNull();
	});

	it('конфиг диспетчера не прочитан — плашка с причиной', async () => {
		api.getDispatcherConfig.mockRejectedValue(new Error('disp 500'));
		render(Page);
		expect(await screen.findByText('disp 500')).toBeTruthy();
		expect(screen.getByText(new RegExp(`^${m.servers_ext_dispatcher_load_error()}`))).toBeTruthy();
	});

	it('диспетчер запущен — раздел есть', async () => {
		api.getDispatcherConfig.mockResolvedValue(dispatcher({ running: true }));
		render(Page);
		expect(await screen.findByTestId('dispatcher-status-badge')).toBeTruthy();
	});

	it('в диспетчере есть домены — раздел есть', async () => {
		api.getDispatcherConfig.mockResolvedValue(
			dispatcher({ routes: [{ id: 'r', domain: 'a.example.com', description: '', route_xray: true, route_telegram: false, enabled: true }] }),
		);
		render(Page);
		expect(await screen.findByTestId('dispatcher-status-badge')).toBeTruthy();
	});

	it('?focus=dispatcher после открытия страницы — раздел появляется', async () => {
		render(Page);
		await screen.findByText('home.keenetic.pro');
		expect(dispatcherTitle()).toBeNull();
		pg.store.set({ url: new URL('http://router/servers/external?focus=dispatcher') });
		expect(await screen.findByTestId('dispatcher-status-badge')).toBeTruthy();
	});

	it('показанный раз раздел не пропадает, когда диспетчер остановился', async () => {
		api.getDispatcherConfig.mockResolvedValue(dispatcher({ running: true }));
		render(Page);
		await screen.findByTestId('dispatcher-status-badge');
		api.getDispatcherConfig.mockResolvedValue(dispatcher({ running: false }));
		invalidateResource('servers.ingress');
		await waitFor(() => expect(api.getDispatcherConfig).toHaveBeenCalledTimes(2));
		await waitFor(() =>
			expect(screen.getByTestId('dispatcher-status-badge')).toHaveTextContent(m.servers_dispatcher_status_stopped({ port: '9009' })),
		);
	});

	it('?focus=dispatcher — прокрутка один раз, SSE-перечитывание её не повторяет', async () => {
		const scroll = vi.fn();
		Element.prototype.scrollIntoView = scroll;
		pg.store.set({ url: new URL('http://router/servers/external?focus=dispatcher') });
		render(Page);
		await screen.findByTestId('dispatcher-status-badge');
		await waitFor(() => expect(scroll).toHaveBeenCalledTimes(1));
		invalidateResource('servers.ingress');
		await waitFor(() => expect(api.getDispatcherConfig).toHaveBeenCalledTimes(2));
		await new Promise((r) => setTimeout(r, 0));
		expect(scroll).toHaveBeenCalledTimes(1);
	});

	it('«Обновить» в разделе диспетчера перечитывает его', async () => {
		api.getDispatcherConfig.mockResolvedValue(dispatcher({ running: true }));
		render(Page);
		await screen.findByTestId('dispatcher-status-badge');
		await fireEvent.click(screen.getByRole('button', { name: m.common_refresh() }));
		await waitFor(() => expect(api.getDispatcherConfig).toHaveBeenCalledTimes(2));
	});

	it('мастер применил и закрылся — разведка KeenDNS перечитывается один раз', async () => {
		render(Page);
		await screen.findByText('home.keenetic.pro');
		await waitFor(() => expect(h.wizard).not.toBeNull());
		(h.wizard!.onclose as () => void)();
		await new Promise((r) => setTimeout(r, 0));
		expect(api.getWizardKeenDNS).toHaveBeenCalledTimes(1);
		(h.wizard!.onapplied as () => void)();
		(h.wizard!.onclose as () => void)();
		await waitFor(() => expect(api.getWizardKeenDNS).toHaveBeenCalledTimes(2));
		(h.wizard!.onclose as () => void)();
		await new Promise((r) => setTimeout(r, 0));
		expect(api.getWizardKeenDNS).toHaveBeenCalledTimes(2);
	});

	it('«Обновить» не прочитал — причина видна в разделе', async () => {
		api.getDispatcherConfig.mockResolvedValue(dispatcher({ running: true }));
		render(Page);
		await screen.findByTestId('dispatcher-status-badge');
		api.getDispatcherConfig.mockRejectedValue(new Error('disp 503'));
		await fireEvent.click(screen.getByRole('button', { name: m.common_refresh() }));
		expect(await screen.findByText('disp 503')).toBeTruthy();
		expect(screen.getByTestId('dispatcher-status-badge')).toBeTruthy();
	});
});
