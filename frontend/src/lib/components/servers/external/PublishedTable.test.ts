// Таблица «Опубликовано в интернете»: строки VLESS и Telegram, плашки
// недоступных сервисов, меню строки и окна правки.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import tableSource from '$lib/components/tunnels/table/TunnelTable.svelte?raw';
import { phoneBlock, phoneHidden, ruleFor } from '$lib/test-utils/cssRules';
import type { XrayStatus, TgWebProxyStatus } from '$lib/types';
import { config, ep, reality, status } from '../vless/vlessFixtures.test-util';
import { tgConfig, tgStatus } from '../telegram/tgFixtures.test-util';

const api = vi.hoisted(() => ({
	getXrayServerConfig: vi.fn(),
	getXrayTuning: vi.fn(),
	getXrayReality: vi.fn(),
	getTgWebProxyConfig: vi.fn(),
	updateXrayServerConfig: vi.fn(),
	updateXrayReality: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
const nav = vi.hoisted(() => ({ goto: vi.fn() }));
vi.mock('$app/navigation', () => nav);
const h = vi.hoisted(() => ({
	vless: null as Record<string, unknown> | null,
	tg: null as Record<string, unknown> | null,
}));
vi.mock('../vless/VlessEndpointEditor.svelte', () => ({
	default: (_a: unknown, props: Record<string, unknown>) => {
		h.vless = props;
	},
}));
vi.mock('../telegram/TgSettingsEditor.svelte', () => ({
	default: (_a: unknown, props: Record<string, unknown>) => {
		h.tg = props;
	},
}));

import PublishedTable from './PublishedTable.svelte';

const discovery = { state: 'ready', enabled: true, domain: 'home.keenetic.pro', mode: 'direct', cert_ok: true, publications: [], wan_ip_private: false };

function setup() {
	api.getXrayServerConfig.mockResolvedValue(config());
	api.getXrayTuning.mockResolvedValue(null);
	api.getXrayReality.mockResolvedValue(reality());
	api.getTgWebProxyConfig.mockResolvedValue(tgConfig({ scenario: 'direct_fake_tls' }));
}

function mount(over: { xrayStatus?: XrayStatus | null; xrayError?: string; tgStatus?: TgWebProxyStatus | null; tgError?: string } = {}) {
	const props = {
		xrayStatus: status({ pid: 42 }),
		xrayError: null,
		tgStatus: tgStatus(),
		tgError: null,
		keendnsDiscovery: discovery,
		onadd: vi.fn(),
		onopenwizard: vi.fn(),
		onrefreshxray: vi.fn(),
		onrefreshtg: vi.fn(),
		...over,
	};
	render(PublishedTable, { props: props as never });
	return props;
}

const rowOf = (text: string) => screen.getByText(text).closest('tr')!;
async function openMenu(text: string) {
	await fireEvent.click(within(rowOf(text)).getByRole('button', { name: m.tunnels_row_menu() }));
}
const menuItems = () => screen.getAllByRole('menuitem').map((i) => i.textContent?.trim());

beforeEach(() => {
	vi.clearAllMocks();
	h.vless = h.tg = null;
	setup();
});
afterEach(() => cleanup());

describe('PublishedTable: строки и плашки', () => {
	it('адрес, сервис, способ, состояние', async () => {
		mount();
		await screen.findByText('vless.home.keenetic.pro:443');
		const row = rowOf('vless.home.keenetic.pro:443');
		expect(row).toHaveTextContent('VLESS');
		expect(row).toHaveTextContent(m.servers_ext_published_state_ok());
		expect(rowOf('tg.example.com:8443')).toHaveTextContent(m.servers_ext_lbl_telegram_mtproto());
		expect(rowOf('91.144.142.72:2053')).toHaveTextContent(m.servers_vless_scheme_reality());
	});

	it('телефон: способ виден в раскладке, без разрыва строки', async () => {
		mount();
		await screen.findByText('vless.home.keenetic.pro:443');
		const tr = rowOf('91.144.142.72:2053');
		const td = within(tr).getByText(m.servers_vless_scheme_reality()).closest('td')!;
		expect(phoneHidden(tableSource, tr)).not.toContain(td);
		expect(ruleFor(phoneBlock(tableSource), '.col-phone', td)).toMatch(/nowrap/);
	});

	it('xray и Telegram не установлены — плашки с причиной, таблицы нет', async () => {
		mount({ xrayStatus: status({ installed: false, unavailable_reason: 'нет пакета xhttpd' }), tgStatus: tgStatus({ installed: false }) });
		expect(await screen.findByText('нет пакета xhttpd')).toBeTruthy();
		expect(screen.getByText(m.servers_tg_not_installed_desc())).toBeTruthy();
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.queryByText(m.servers_ext_published_empty())).toBeNull();
	});

	it('запрос xray упал — плашка с причиной, строки Telegram на месте', async () => {
		mount({ xrayStatus: null, xrayError: 'xray 502' });
		expect(await screen.findByText('xray 502')).toBeTruthy();
		expect(await screen.findByText('tg.example.com:8443')).toBeTruthy();
	});

	it('конфиг Telegram не прочитан — плашка с причиной', async () => {
		api.getTgWebProxyConfig.mockRejectedValue(new Error('tg config 500'));
		mount();
		expect(await screen.findByText('tg config 500')).toBeTruthy();
		expect(await screen.findByText('vless.home.keenetic.pro:443')).toBeTruthy();
	});

	it('Reality не прочитан — плашка с причиной, точки XHTTP на месте', async () => {
		api.getXrayReality.mockRejectedValue(new Error('reality 500'));
		mount();
		expect(await screen.findByText('reality 500')).toBeTruthy();
		expect(screen.getByText(new RegExp(`^${m.servers_ext_published_reality_load_error()}`))).toBeTruthy();
		expect(await screen.findByText('vless.home.keenetic.pro:443')).toBeTruthy();
	});

	it('ничего не опубликовано — серая плашка', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [] }));
		api.getXrayReality.mockResolvedValue(reality({ enabled: false, public_key: '' }));
		api.getTgWebProxyConfig.mockResolvedValue(tgConfig({ scenario: 'direct_fake_tls', direct_host: '' }));
		mount();
		expect(await screen.findByText(m.servers_ext_published_empty())).toBeTruthy();
	});

	it('«Добавить» — мастер', async () => {
		const props = mount();
		await fireEvent.click(screen.getByRole('button', { name: m.common_add() }));
		expect(props.onadd).toHaveBeenCalled();
	});
});

describe('PublishedTable: меню строки', () => {
	it('VLESS: открыть на странице · изменить · удалить; Telegram — без удаления', async () => {
		mount();
		await screen.findByText('vless.home.keenetic.pro:443');
		await openMenu('vless.home.keenetic.pro:443');
		expect(menuItems()).toEqual([m.servers_ext_published_open_service(), m.common_edit(), m.common_delete()]);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_ext_published_open_service() }));
		expect(nav.goto).toHaveBeenCalledWith('/servers/vless');

		await openMenu('tg.example.com:8443');
		expect(menuItems()).toEqual([m.servers_ext_published_open_service(), m.common_edit()]);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_ext_published_open_service() }));
		expect(nav.goto).toHaveBeenCalledWith('/servers/telegram');
	});

	it('«Изменить» VLESS — окно точки входа с разведкой KeenDNS страницы', async () => {
		mount();
		await screen.findByText('vless.home.keenetic.pro:443');
		await openMenu('vless.home.keenetic.pro:443');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_edit() }));
		await waitFor(() => expect(h.vless).not.toBeNull());
		expect(h.vless!.target).toEqual({ kind: 'endpoint', endpoint: ep() });
		expect((h.vless!.context as { keendnsDiscovery: unknown }).keendnsDiscovery).toEqual(discovery);
	});

	it('«Изменить» Telegram — настройки; после сохранения статус и конфиг перечитываются', async () => {
		const props = mount();
		await screen.findByText('tg.example.com:8443');
		await openMenu('tg.example.com:8443');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_edit() }));
		await waitFor(() => expect(h.tg).not.toBeNull());
		(h.tg!.onsaved as (linksUnchanged?: boolean) => void)(true);
		expect(props.onrefreshtg).toHaveBeenCalled();
		await waitFor(() => expect(api.getTgWebProxyConfig).toHaveBeenCalledTimes(2));
		(h.tg!.onopenwizard as () => void)();
		expect(props.onopenwizard).toHaveBeenCalled();
	});

	it('«Удалить» VLESS — подтверждение и запись свежего списка без точки', async () => {
		api.updateXrayServerConfig.mockImplementation(async (c) => c);
		const props = mount();
		await screen.findByText('vless.home.keenetic.pro:443');
		await openMenu('vless.home.keenetic.pro:443');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dlg = await screen.findByRole('dialog');
		await fireEvent.click(within(dlg).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalled());
		expect(api.updateXrayServerConfig.mock.calls[0][0].endpoints).toEqual([]);
		expect(props.onrefreshxray).toHaveBeenCalled();
	});
});
