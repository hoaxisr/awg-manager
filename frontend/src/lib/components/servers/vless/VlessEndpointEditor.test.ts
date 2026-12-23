// Окно точки входа VLESS (широкое): слева способ и адрес, справа транспорт.
// Черновик — с момента открытия; список точек пишется поверх свежего конфига.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { XrayEndpointConfig } from '$lib/types';
import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
import type { VlessEndpointContext, VlessEndpointTarget } from './vlessData';
import { VLESS_PRESET_LABELS } from '../external-access/connectionLabels';
import { notifications } from '$lib/stores/notifications';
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

const NEW: VlessEndpointTarget = { kind: 'new' };
const REALITY: VlessEndpointTarget = { kind: 'reality' };
const edit = (endpoint: XrayEndpointConfig): VlessEndpointTarget => ({ kind: 'endpoint', endpoint });

function mount(target: VlessEndpointTarget, context = ctx()) {
	const props = { target, context, onclose: vi.fn(), onsaved: vi.fn() };
	const r = render(VlessEndpointEditor, { props });
	return { props, ...r };
}

const save = () => fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
const sentEndpoints = () => api.updateXrayServerConfig.mock.calls[0][0].endpoints as XrayEndpointConfig[];

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('VlessEndpointEditor: точка входа', () => {
	it('широкое окно: группы «Основное и адрес» и «Транспорт», четыре способа', () => {
		mount(NEW);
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
		const { props } = mount(NEW);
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
		mount(NEW, ctx({ keendnsDiscovery: null }));
		await save();
		expect(await screen.findByText(m.servers_xray_ep_domain_required())).toBeTruthy();
		expect(api.getXrayServerConfig).not.toHaveBeenCalled();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
	});

	it('очищенный порт — поле пустое, «Укажите порт», запроса нет', async () => {
		mount(edit(ep()));
		const port = screen.getByLabelText<HTMLInputElement>(m.servers_vless_ep_port());
		await fireEvent.input(port, { target: { value: '' } });
		expect(port.value).toBe('');
		expect(screen.getByText(m.servers_port_required())).toBeTruthy();
		await save();
		expect(api.getXrayServerConfig).not.toHaveBeenCalled();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
	});

	it.each(['0', '70000'])('порт %s — ошибка диапазона видна, запроса нет', async (value) => {
		mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_vless_ep_port()), { target: { value } });
		expect(screen.getByText(m.servers_port_range({ min: '1', max: '65535' }))).toBeTruthy();
		await save();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
	});

	it('правка: заменяет точку по id, остальные из свежего конфига не трогает', async () => {
		const foreign = ep({ id: 'ep-foreign', name: 'Foreign' });
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [ep(), foreign] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Renamed' } });
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		const list = sentEndpoints();
		expect(list).toHaveLength(2);
		expect(list[0]).toMatchObject({ id: 'ep-pub', name: 'Renamed' });
		expect(list[1]).toMatchObject({ id: 'ep-foreign', name: 'Foreign' });
	});

	it('правка не возвращает enabled, выключенный другим окном', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [ep({ enabled: false })] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Renamed' } });
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		expect(sentEndpoints()[0]).toMatchObject({ id: 'ep-pub', name: 'Renamed', enabled: false });
	});

	it('правка пишет только изменённое: умолчания транспорта не сохраняются', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [ep()] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Renamed' } });
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		expect(sentEndpoints()[0]).toEqual({ ...ep(), name: 'Renamed' });
	});

	it('«Сохранить» без правок — окно закрывается, запроса нет', async () => {
		const { props } = mount(edit(ep()));
		await save();
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(api.getXrayServerConfig).not.toHaveBeenCalled();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
		expect(props.onsaved).not.toHaveBeenCalled();
	});

	it('точку удалили, пока окно открыто — ошибка, не воскрешаем', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [] }));
		const { props } = mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Renamed' } });
		await save();
		expect((await screen.findByRole('alert')).textContent).toContain(m.servers_vless_ep_gone());
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
		expect(props.onclose).not.toHaveBeenCalled();
	});

	it('смена способа на CDN: источник — KeenDNS, стандартное имя меняется', async () => {
		api.getXrayServerConfig.mockResolvedValue(config());
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount(NEW);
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
		const { props } = mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'X' } });
		await save();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('conflict');
		expect(props.onclose).not.toHaveBeenCalled();
		expect(props.onsaved).not.toHaveBeenCalled();
	});

	it('новый контекст из SSE не перетирает набранное', async () => {
		const { rerender } = mount(edit(ep()));
		await fireEvent.input(screen.getByLabelText(m.servers_vless_ep_name()), { target: { value: 'Typed' } });
		await rerender({ target: edit(ep({ name: 'From SSE' })), context: ctx({ endpoints: [ep({ name: 'From SSE' })] }) });
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_vless_ep_name()).value).toBe('Typed');
	});
});

describe('VlessEndpointEditor: транспорт XHTTP', () => {
	const savedEndpoint = async () => {
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		return sentEndpoints()[0];
	};

	beforeEach(() => {
		api.getXrayServerConfig.mockResolvedValue(config({ endpoints: [ep()] }));
		api.updateXrayServerConfig.mockResolvedValue(config());
	});

	it('без сырых select и полей: профиль, блок и потоки — радиокнопки', async () => {
		const { container } = mount(edit(ep()));
		expect(container.ownerDocument.querySelector('select')).toBeNull();
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_xray_tr_fp_title() }));
		expect(screen.getByRole('radiogroup', { name: m.servers_xray_tr_chunk_label() })).toBeTruthy();
		expect(screen.getByRole('radiogroup', { name: m.servers_xray_tr_ways_label() })).toBeTruthy();
	});

	it('FiniteProto: блок и потоки попадают в точку', async () => {
		mount(edit(ep()));
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_xray_tr_fp_title() }));
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_xray_tr_chunk256() }));
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_xray_tr_ways2() }));
		const sent = await savedEndpoint();
		expect(sent.mode).toBe('finiteproto');
		expect(sent.xhttp_tuning).toMatchObject({ fp_chunk_bytes: 262144, fp_max_ways: 2 });
	});

	it('свой профиль: X-Padding и Xmux правятся полем и переключателем', async () => {
		mount(edit(ep()));
		await fireEvent.click(screen.getByRole('radio', { name: VLESS_PRESET_LABELS.custom.title }));
		await fireEvent.input(screen.getByLabelText(m.servers_xray_tr_padding_label()), { target: { value: '200-300' } });
		await fireEvent.click(screen.getByRole('checkbox', { name: m.servers_xray_tr_xmux_label() }));
		const sent = await savedEndpoint();
		expect(sent.xhttp_tuning).toMatchObject({ preset: 'custom', x_padding_bytes: '200-300', enable_xmux: true });
	});

	it('готовый профиль: параметры только для чтения, «Расширенные» раскрывают их', async () => {
		mount(edit(ep()));
		expect(screen.queryByText(m.servers_xray_tr_padding_label())).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_xray_tr_advanced() }));
		expect(screen.getByText(m.servers_xray_tr_padding_label())).toBeTruthy();
		expect(screen.queryByLabelText(m.servers_xray_tr_padding_label())).toBeNull();
	});
});

describe('VlessEndpointEditor: Reality', () => {
	const destInput = () => screen.getByDisplayValue<HTMLInputElement>('www.microsoft.com:443');

	it('«Сохранить» — updateXrayReality только с изменённым', async () => {
		api.updateXrayReality.mockResolvedValue(reality());
		const { props } = mount(REALITY);
		await fireEvent.click(screen.getByRole('radio', { name: 'XHTTP (stream-one)' }));
		await save();
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ transport: 'xhttp' }));
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
	});

	it('выключенный Reality после смены сайта-маскировки остаётся выключенным', async () => {
		api.updateXrayReality.mockResolvedValue(reality({ enabled: false }));
		mount(REALITY, ctx({ realityState: reality({ enabled: false }) }));
		await fireEvent.input(destInput(), { target: { value: 'www.example.com:443' } });
		await save();
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ dest: 'www.example.com:443', server_names: [] }));
	});

	it('Reality без правок — окно закрывается, запроса нет', async () => {
		const { props } = mount(REALITY);
		await save();
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(api.updateXrayReality).not.toHaveBeenCalled();
	});

	it('добавление Reality (ключей ещё нет) — включает и шлёт всю форму', async () => {
		api.updateXrayReality.mockResolvedValue(reality());
		const fresh = reality({ enabled: false, public_key: '', public_host: '' });
		mount(NEW, ctx({ realityState: fresh }));
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_vless_scheme_reality() }));
		await save();
		await waitFor(() =>
			expect(api.updateXrayReality).toHaveBeenCalledWith({
				enabled: true,
				port: 2053,
				transport: 'tcp',
				dest: 'www.microsoft.com:443',
				server_names: ['www.microsoft.com'],
				public_host: '',
			}),
		);
	});

	for (const [what, target] of [
		['новой точки', NEW],
		['XHTTP-точки', edit(ep())],
	] as const) {
		it(`выбор Reality в окне ${what} — включает Reality и шлёт форму`, async () => {
			api.updateXrayReality.mockResolvedValue(reality());
			const { props } = mount(target, ctx({ realityState: reality({ enabled: false }) }));
			await fireEvent.click(screen.getByRole('radio', { name: m.servers_vless_scheme_reality() }));
			await save();
			await waitFor(() =>
				expect(api.updateXrayReality).toHaveBeenCalledWith({
					enabled: true,
					port: 2053,
					transport: 'tcp',
					dest: 'www.microsoft.com:443',
					server_names: ['www.microsoft.com'],
					public_host: '91.144.142.72',
				}),
			);
			await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		});
	}

	it('Reality уже включён: выбор его в окне другой точки — «сохранено», не «добавлено»', async () => {
		api.updateXrayReality.mockResolvedValue(reality());
		mount(NEW);
		await fireEvent.click(screen.getByRole('radio', { name: m.servers_vless_scheme_reality() }));
		await save();
		await waitFor(() => expect(notifications.success).toHaveBeenCalledWith(m.servers_xray_reality_saved()));
	});

	it('сайт — IP без SNI: подсказка «нужен SNI», сохранение не уходит', async () => {
		const { props } = mount(REALITY);
		const sni = screen.getByDisplayValue<HTMLInputElement>('www.microsoft.com');
		await fireEvent.input(destInput(), { target: { value: '1.2.3.4:443' } });
		expect(sni.value).toBe('');
		expect(sni.placeholder).not.toContain('1.2.3.4');
		expect(screen.getByText(m.servers_xray_reality_sni_required_ip())).toBeTruthy();
		await save();
		expect(api.updateXrayReality).not.toHaveBeenCalled();
		expect(props.onclose).not.toHaveBeenCalled();
		await fireEvent.input(sni, { target: { value: 'www.example.com' } });
		await save();
		await waitFor(() =>
			expect(api.updateXrayReality).toHaveBeenCalledWith({ dest: '1.2.3.4:443', server_names: ['www.example.com'] }),
		);
	});

	it('новый сайт-маскировка: SNI старого сайта очищается, отправляется пустым', async () => {
		api.updateXrayReality.mockResolvedValue(reality());
		mount(REALITY);
		const sni = screen.getByDisplayValue<HTMLInputElement>('www.microsoft.com');
		await fireEvent.input(destInput(), { target: { value: 'www.example.com:443' } });
		expect(sni.value).toBe('');
		await save();
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ dest: 'www.example.com:443', server_names: [] }));
	});

	it('свой SNI сохраняется при смене сайта и отправляется явно (и для IP-адреса)', async () => {
		api.updateXrayReality.mockResolvedValue(reality());
		mount(REALITY, ctx({ realityState: reality({ server_names: ['a.example'] }) }));
		await fireEvent.input(destInput(), { target: { value: '1.2.3.4:443' } });
		expect(screen.getByDisplayValue<HTMLInputElement>('a.example')).toBeTruthy();
		await save();
		await waitFor(() => expect(api.updateXrayReality).toHaveBeenCalledWith({ dest: '1.2.3.4:443', server_names: ['a.example'] }));
	});

	it('у способа Reality — подсказка про белый IP', async () => {
		mount(NEW);
		await fireEvent.click(screen.getByRole('button', { name: m.ui_field_help_aria({ label: m.servers_vless_col_scheme() }) }));
		expect(await screen.findByText(new RegExp(m.servers_xray_needs_white_ip()))).toBeTruthy();
	});

	it('порт вне 1024–65535 — ошибка, запроса нет', async () => {
		mount(REALITY);
		await fireEvent.input(screen.getByDisplayValue('2053'), { target: { value: '80' } });
		await save();
		expect(await screen.findByText(m.servers_xray_ep_port_range())).toBeTruthy();
		expect(api.updateXrayReality).not.toHaveBeenCalled();
	});

	it('проверка сайта-маскировки — checkXrayRealityDest', async () => {
		api.checkXrayRealityDest.mockResolvedValue({ dest: 'www.microsoft.com:443', ok: true, tls13: true, h2: true, x25519: true, latency_ms: 12, server_name: '' });
		mount(REALITY);
		await fireEvent.click(within(destInput().closest('.rf-dest-row') as HTMLElement).getByRole('button', { name: m.common_check() }));
		await waitFor(() => expect(api.checkXrayRealityDest).toHaveBeenCalledWith('www.microsoft.com:443', 'www.microsoft.com'));
	});

	it('публичный ключ и «Сменить ключи» с подтверждением', async () => {
		api.updateXrayReality.mockResolvedValue(reality({ public_key: 'NEW' }));
		const { props } = mount(REALITY);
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

	it('состояние Reality не прочитано — причина и «Повторить»; сохранить вслепую нельзя', async () => {
		api.getXrayReality.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		mount(REALITY, ctx({ realityState: null }));
		expect(await screen.findByText(`${m.servers_ext_published_reality_load_error()}: панель не отвечает`)).toBeTruthy();
		const button = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_save() });
		expect(button().disabled).toBe(true);
		expect(screen.queryByDisplayValue('2053')).toBeNull();

		api.getXrayReality.mockResolvedValueOnce(reality());
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(await screen.findByDisplayValue('2053')).toBeTruthy();
		expect(button().disabled).toBe(false);
	});

	it('Reality не прочитан, а правят точку XHTTP — её окно работает', async () => {
		api.getXrayReality.mockRejectedValueOnce(new Error('x'));
		mount(edit(ep()), ctx({ realityState: null }));
		await waitFor(() => expect(api.getXrayReality).toHaveBeenCalled());
		expect(screen.getByRole<HTMLButtonElement>('button', { name: m.common_save() }).disabled).toBe(false);
	});
});
