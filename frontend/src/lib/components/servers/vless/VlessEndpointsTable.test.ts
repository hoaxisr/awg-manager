// Таблица «Точки входа» VLESS: способы Reality / KeenDNS прямой / KeenDNS облако /
// CDN, ⋮ — Изменить · Удалить; список пишется поверх свежего конфига.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import tableSource from '$lib/components/tunnels/table/TunnelTable.svelte?raw';
import { phoneBlock, phoneHidden, ruleFor } from '$lib/test-utils/cssRules';
import type { XrayEndpointConfig } from '$lib/types';
import type { XrayRealityState } from '$lib/types/xray';
import { config, ep, reality } from './vlessFixtures.test-util';

const api = vi.hoisted(() => ({
	getXrayServerConfig: vi.fn(),
	updateXrayServerConfig: vi.fn(),
	updateXrayReality: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const notifications = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications }));

import VlessEndpointsTable from './VlessEndpointsTable.svelte';

const pub = ep();
const cloud = ep({ id: 'ep-cloud', name: 'Cloud', origin_type: 'cloud_address', public_domain: 'vless.cloud.netcraze.pro', mode: 'packet-up' });
const cdn = ep({
	id: 'ep-cdn',
	name: 'Edge',
	connection_way: 'external_https',
	public_domain: 'cdn.example.com',
	origin_host: 'vless.home.keenetic.pro',
	mode: 'packet-up',
});

function mount(endpoints: XrayEndpointConfig[], realityState: XrayRealityState | null = null) {
	const props = {
		config: config({ endpoints }),
		endpoints,
		tuning: null,
		realityState,
		onadd: vi.fn(),
		onedit: vi.fn(),
		onchanged: vi.fn(),
	};
	render(VlessEndpointsTable, { props });
	return props;
}

async function openMenu(name: string) {
	const row = screen.getByText(name).closest('tr')!;
	await fireEvent.click(within(row).getByRole('button', { name: m.tunnels_row_menu() }));
}
const menuItems = () => screen.getAllByRole('menuitem').map((i) => i.textContent?.trim());
const rowOf = (name: string) => screen.getByText(name).closest('tr')!;

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('VlessEndpointsTable: вид', () => {
	it('колонки Название · Способ · Адрес · Транспорт', () => {
		mount([pub]);
		const headers = within(screen.getByRole('table'))
			.getAllByRole('columnheader')
			.map((h) => h.textContent?.trim())
			.filter(Boolean);
		expect(headers).toEqual([
			m.servers_vless_col_name(),
			m.servers_vless_col_scheme(),
			m.servers_vless_col_address(),
			m.servers_vless_col_transport(),
		]);
	});

	it('четыре способа: KeenDNS прямой, KeenDNS облако, CDN, Reality', () => {
		mount([pub, cloud, cdn], reality());
		expect(within(rowOf('Home')).getByText(m.servers_vless_scheme_keendns_public())).toBeTruthy();
		expect(within(rowOf('Cloud')).getByText(m.servers_vless_scheme_keendns_cloud())).toBeTruthy();
		expect(within(rowOf('Edge')).getByText(m.servers_vless_scheme_cdn())).toBeTruthy();
		const r = rowOf(m.servers_xray_reality_row_name());
		expect(within(r).getByText(m.servers_vless_scheme_reality())).toBeTruthy();
		expect(within(r).getByText(`91.144.142.72:2053 ${m.servers_xray_masquerade_as({ sni: 'www.microsoft.com' })}`)).toBeTruthy();
	});

	it('адрес: домен:порт и путь; у CDN — источник', () => {
		mount([pub, cdn]);
		expect(within(rowOf('Home')).getByText('vless.home.keenetic.pro:443/cdn-bridge/')).toBeTruthy();
		expect(within(rowOf('Edge')).getByText('cdn.example.com:443/cdn-bridge/ → vless.home.keenetic.pro')).toBeTruthy();
	});

	it('телефон: адрес виден, без разрыва строки', () => {
		mount([pub]);
		const tr = rowOf('Home');
		const td = within(tr).getByText('vless.home.keenetic.pro:443/cdn-bridge/').closest('td')!;
		expect(phoneHidden(tableSource, tr)).not.toContain(td);
		expect(ruleFor(phoneBlock(tableSource), '.col-phone', td)).toMatch(/nowrap/);
	});

	it('транспорт: XHTTP с режимом; Reality — TCP', () => {
		mount([pub], reality());
		expect(rowOf('Home').textContent).toContain('XHTTP (stream-one)');
		expect(rowOf(m.servers_xray_reality_row_name()).textContent).toContain('TCP (raw)');
	});

	it('нет точек входа — плашка и «Добавить точку входа»', async () => {
		const props = mount([]);
		expect(screen.getByText(m.servers_vless_endpoints_empty())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_vless_endpoints_add() }));
		expect(props.onadd).toHaveBeenCalledTimes(1);
	});

	it('ошибка Reality видна под таблицей', () => {
		mount([pub], reality({}, { last_error: 'bind failed', runtime: { running: false, active_conns: 0 } }));
		expect(screen.getByText(/bind failed/)).toBeTruthy();
	});
});

describe('VlessEndpointsTable: меню', () => {
	it('⋮ Изменить · Удалить; «Изменить» отдаёт точку входа или Reality', async () => {
		const props = mount([pub, cdn], reality());
		await openMenu('Edge');
		expect(menuItems()).toEqual([m.common_edit(), m.common_delete()]);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_edit() }));
		expect(props.onedit).toHaveBeenCalledWith({ kind: 'endpoint', endpoint: cdn });
		await openMenu(m.servers_xray_reality_row_name());
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_edit() }));
		expect(props.onedit).toHaveBeenLastCalledWith({ kind: 'reality' });
	});

	it('единственную точку входа удалить нельзя — пункта нет', async () => {
		mount([pub]);
		await openMenu('Home');
		expect(menuItems()).toEqual([m.common_edit()]);
	});

	it('последнюю включённую точку удалить нельзя: Reality выключен — у XHTTP пункта нет', async () => {
		mount([pub], reality({ enabled: false }));
		await openMenu('Home');
		expect(menuItems()).toEqual([m.common_edit()]);
		cleanup();
		// Выключенную точку при включённом Reality удалить можно, Reality — нет.
		mount([ep({ enabled: false })], reality());
		await openMenu('Home');
		expect(menuItems()).toEqual([m.common_edit(), m.common_delete()]);
		cleanup();
		mount([ep({ enabled: false })], reality());
		await openMenu(m.servers_xray_reality_row_name());
		expect(menuItems()).toEqual([m.common_edit()]);
	});

	it('«Удалить»: подтверждение → список из свежего конфига без этой точки', async () => {
		const foreign = ep({ id: 'ep-new', name: 'Added elsewhere' });
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [pub, cdn, foreign], listen_port: 9100 }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		const props = mount([pub, cdn]);
		await openMenu('Edge');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		const sent = api.updateXrayServerConfig.mock.calls[0][0];
		expect(sent.endpoints.map((e: XrayEndpointConfig) => e.id)).toEqual(['ep-pub', 'ep-new']);
		expect(sent.listen_port).toBe(9100);
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});

	it('«Удалить» Reality: подтверждение → updateXrayReality({ reset: true })', async () => {
		api.updateXrayReality.mockResolvedValue(reality({ enabled: false, public_key: '' }));
		const props = mount([pub], reality());
		await openMenu(m.servers_xray_reality_row_name());
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ reset: true }));
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});
});

describe('VlessEndpointsTable: переключатель', () => {
	it('выключение — enabled:false в свежем списке', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [pub, cdn] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		const props = mount([pub, cdn]);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Edge' }));
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		const sent = api.updateXrayServerConfig.mock.calls[0][0];
		expect(sent.endpoints.find((e: XrayEndpointConfig) => e.id === 'ep-cdn').enabled).toBe(false);
		expect(sent.endpoints.find((e: XrayEndpointConfig) => e.id === 'ep-pub').enabled).toBe(true);
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});

	it('последнюю включённую без Reality выключить нельзя — ошибка без запроса', async () => {
		mount([pub, ep({ id: 'ep-off', name: 'Off', enabled: false })]);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Home' }));
		expect(notifications.error).toHaveBeenCalledWith(m.servers_xray_route_keep_one());
		expect(api.getXrayServerConfig).not.toHaveBeenCalled();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
	});

	it('Reality: выключение — updateXrayReality({ enabled: false })', async () => {
		api.updateXrayReality.mockResolvedValue(reality({ enabled: false }));
		const props = mount([pub], reality());
		await fireEvent.click(screen.getByRole('checkbox', { name: m.servers_xray_reality_row_name() }));
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ enabled: false }));
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});
});
