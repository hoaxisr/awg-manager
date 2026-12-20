// Окно точки входа VLESS (широкое): слева способ и адрес, справа транспорт.
// Черновик — с момента открытия; список точек пишется поверх свежего конфига.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { XrayEndpointConfig } from '$lib/types';
import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
import type { VlessEndpointContext } from './vlessData';
import { config, ep, reality } from './vlessFixtures.test-util';

const api = vi.hoisted(() => ({
	getXrayServerConfig: vi.fn(),
	updateXrayServerConfig: vi.fn(),
	updateXrayReality: vi.fn(),
	getXrayReality: vi.fn(),
	checkXrayRealityDest: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));

import VlessEndpointEditor from './VlessEndpointEditor.svelte';

const keendns = {
	domain: 'home.keenetic.pro',
	publications: [{ fqdn: 'vless.home.keenetic.pro', compatible: true }],
} as unknown as KeenDNSDiscovery;

function ctx(over: Partial<VlessEndpointContext> = {}): VlessEndpointContext {
	const c = config();
	return { config: c, endpoints: c.endpoints ?? [], tuning: null, keendnsDiscovery: keendns, realityState: reality(), ...over };
}

function mount(endpoint: XrayEndpointConfig | null, context = ctx(), over: Record<string, unknown> = {}) {
	const props = { endpoint, context, onclose: vi.fn(), onsaved: vi.fn(), ...over };
	const r = render(VlessEndpointEditor, { props });
	return { props, ...r };
}

const save = () => fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
const sentEndpoints = () => api.updateXrayServerConfig.mock.calls[0][0].endpoints as XrayEndpointConfig[];

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('VlessEndpointEditor: точка входа', () => {
	it('широкое окно: группы «Основное и адрес» и «Транспорт», четыре способа', () => {
		mount(null);
		expect(screen.getByRole('heading', { name: m.servers_vless_ep_group_main() })).toBeTruthy();
		expect(screen.getByRole('heading', { name: m.servers_vless_ep_group_transport() })).toBeTruthy();
		for (const label of [
			m.servers_vless_scheme_keendns_public(),
			m.servers_vless_scheme_keendns_cloud(),
			m.servers_vless_scheme_cdn(),
			m.servers_vless_scheme_reality(),
		]) {
			expect(screen.getByRole('radio', { name: label })).toBeTruthy();
		}
	});

	it('новая: домен KeenDNS подставлен, «Сохранить» добавляет точку в свежий список', async () => {
		const foreign = ep({ id: 'ep-foreign', name: 'Foreign' });
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [ep(), foreign] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		const { props } = mount(null);
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_vless_ep_domain_keendns()).value).toBe('vless.home.keenetic.pro');
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		const list = sentEndpoints();
		expect(list.map((e) => e.id).slice(0, 2)).toEqual(['ep-pub', 'ep-foreign']);
		expect(list[2]).toMatchObject({ public_domain: 'vless.home.keenetic.pro', connection_way: 'direct', origin_type: 'public_address' });
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(props.onsaved).toHaveBeenCalled();
	});

	it('пустой домен — ошибка у поля, запроса нет', async () => {
		mount(null, ctx({ keendnsDiscovery: null }));
		await save();
		expect(await screen.findByText(m.servers_xray_ep_domain_required())).toBeTruthy();
		expect(api.getXrayServerConfig).not.toHaveBeenCalled();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
	});

	it('правка: заменяет точку по id, остальные из свежего конфига не трогает', async () => {
		const foreign = ep({ id: 'ep-foreign', name: 'Foreign' });
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [ep(), foreign] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount(ep());
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Renamed' } });
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		const list = sentEndpoints();
		expect(list).toHaveLength(2);
		expect(list[0]).toMatchObject({ id: 'ep-pub', name: 'Renamed' });
		expect(list[1]).toMatchObject({ id: 'ep-foreign', name: 'Foreign' });
	});

	it('смена способа на CDN: источник — KeenDNS, стандартное имя меняется', async () => {
		api.getXrayServerConfig.mockResolvedValue(config());
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount(null);
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_vless_scheme_cdn() }));
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_vless_ep_origin()).value).toBe('vless.home.keenetic.pro');
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_domain_cdn()), { target: { value: 'cdn.example.com' } });
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalled());
		const added = sentEndpoints().at(-1)!;
		expect(added).toMatchObject({ connection_way: 'external_https', public_domain: 'cdn.example.com', origin_host: 'vless.home.keenetic.pro' });
		expect(added.name).not.toMatch(/KeenDNS/);
	});

	it('сбой — окно открыто, сообщение с ошибкой', async () => {
		api.getXrayServerConfig.mockResolvedValue(config());
		api.updateXrayServerConfig.mockRejectedValue(new Error('conflict'));
		const { props } = mount(ep());
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'X' } });
		await save();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('conflict');
		expect(props.onclose).not.toHaveBeenCalled();
		expect(props.onsaved).not.toHaveBeenCalled();
	});

	it('новый контекст из SSE не перетирает набранное', async () => {
		const { rerender } = mount(ep());
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Typed' } });
		await rerender({ endpoint: ep({ name: 'From SSE' }), context: ctx({ endpoints: [ep({ name: 'From SSE' })] }) });
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_vless_ep_name()).value).toBe('Typed');
	});
});

describe('VlessEndpointEditor: Reality', () => {
	const destInput = () => screen.getByDisplayValue<HTMLInputElement>('www.microsoft.com:443');

	it('«Сохранить» — updateXrayReality с полями формы', async () => {
		api.updateXrayReality.mockResolvedValue(reality());
		const { props } = mount(null, ctx(), { editReality: true });
		await fireEvent.click(screen.getByRole('radio', { name: 'XHTTP (stream-one)' }));
		await save();
		await waitFor(() =>
			expect(api.updateXrayReality).toHaveBeenCalledWith({
				enabled: true,
				port: 2053,
				transport: 'xhttp',
				dest: 'www.microsoft.com:443',
				server_names: ['www.microsoft.com'],
				public_host: '91.144.142.72',
			}),
		);
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
	});

	it('порт вне 1024–65535 — ошибка, запроса нет', async () => {
		mount(null, ctx(), { editReality: true });
		await fireEvent.input(screen.getByDisplayValue('2053'), { target: { value: '80' } });
		await save();
		expect(await screen.findByText(m.servers_xray_ep_port_range())).toBeTruthy();
		expect(api.updateXrayReality).not.toHaveBeenCalled();
	});

	it('проверка сайта-маскировки — checkXrayRealityDest', async () => {
		api.checkXrayRealityDest.mockResolvedValue({ dest: 'www.microsoft.com:443', ok: true, tls13: true, h2: true, x25519: true, latency_ms: 12, server_name: '' });
		mount(null, ctx(), { editReality: true });
		await fireEvent.click(within(destInput().parentElement!).getByRole('button', { name: m.common_check() }));
		await waitFor(() => expect(api.checkXrayRealityDest).toHaveBeenCalledWith('www.microsoft.com:443', 'www.microsoft.com'));
	});

	it('публичный ключ и «Сменить ключи» с подтверждением', async () => {
		api.updateXrayReality.mockResolvedValue(reality({ public_key: 'NEW' }));
		const { props } = mount(null, ctx(), { editReality: true });
		expect(screen.getByText('PBK')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_xray_reality_change_keys() }));
		expect(api.updateXrayReality).not.toHaveBeenCalled();
		const dialogs = await screen.findAllByRole('dialog');
		await fireEvent.click(within(dialogs.at(-1)!).getByRole('button', { name: m.servers_xray_reality_change_keys() }));
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ regenerate_keys: true }));
		await waitFor(() => expect(screen.getByText('NEW')).toBeTruthy());
		expect(props.onsaved).toHaveBeenCalled();
		expect(props.onclose).not.toHaveBeenCalled();
	});
});
