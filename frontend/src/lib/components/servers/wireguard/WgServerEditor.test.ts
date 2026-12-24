// Окно сервера WireGuard: один «Сохранить» на все группы; частичный сбой
// оставляет окно открытым, применённое больше не считается правкой.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick, type ComponentProps } from 'svelte';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import type { ServersSnapshot } from '$lib/stores/servers';
import type { ManagedServer, WireguardServer } from '$lib/types';

const api = vi.hoisted(() => ({
	getManagedServerPolicies: vi.fn(async () => [{ id: 'Policy0', description: 'Дети' }]),
	suggestManagedServerAddress: vi.fn(async () => ({ address: '10.9.0.1', mask: '24' })),
	createManagedServer: vi.fn(),
	getManagedServers: vi.fn(),
	updateManagedServer: vi.fn(),
	setManagedServerNATMode: vi.fn(),
	setManagedServerLANSegments: vi.fn(),
	setManagedServerPolicy: vi.fn(),
	setWireguardServerEndpoint: vi.fn(),
	setWireguardServerNATEnabled: vi.fn(),
	setWireguardServerPolicy: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

const store = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const state = writable<{ data: unknown; status: string }>({ data: null, status: 'fresh' });
	return {
		state,
		servers: {
			subscribe: state.subscribe,
			applyMutationResponse: vi.fn((s: unknown) => state.set({ data: s, status: 'fresh' })),
			invalidate: vi.fn(),
			refetch: vi.fn(async () => {}),
		},
	};
});
vi.mock('$lib/stores/servers', () => ({ servers: store.servers }));

import WgServerEditor from './WgServerEditor.svelte';

type EditorProps = ComponentProps<typeof WgServerEditor>;

function managed(over: Partial<ManagedServer> = {}): ManagedServer {
	return {
		interfaceName: 'Wireguard5',
		description: 'Дом',
		address: '10.8.0.1',
		mask: '255.255.255.0',
		listenPort: 51820,
		mtu: 1376,
		natMode: 'full',
		policy: '',
		peers: [],
		...over,
	};
}

function system(over: Partial<WireguardServer> = {}): WireguardServer {
	return {
		id: 'Wireguard0',
		interfaceName: 'nwg0',
		description: 'Wireguard VPN Server',
		builtIn: true,
		status: 'up',
		connected: true,
		mtu: 1420,
		address: '172.16.6.1',
		mask: '255.255.255.0',
		publicKey: 'pub',
		listenPort: 41495,
		peers: [],
		natMode: 'full',
		policy: 'none',
		...over,
	};
}

function snapshot(s: Partial<ServersSnapshot>): ServersSnapshot {
	return { servers: [], managed: [], managedStats: {}, ...s };
}

function setStore(s: ServersSnapshot) {
	store.state.set({ data: s, status: 'fresh' });
}

function mount(over: Record<string, unknown> = {}) {
	const onclose = vi.fn();
	const setIngress = vi.fn(async () => {});
	const props = {
		kind: 'managed',
		serverId: 'Wireguard5',
		ingressRefs: [],
		ingressLoaded: true,
		engine: 'sing-box',
		lanSegmentOptions: [{ value: 'Home', label: 'Home' }],
		wanIP: '203.0.113.7',
		wanFailed: false,
		routerIP: '192.168.1.1',
		existingListenPorts: [51820],
		supportsAwg31: false,
		setIngress,
		onclose,
		...over,
	} as EditorProps;
	const view = render(WgServerEditor, { props });
	const rerender = (next: Partial<EditorProps>) => view.rerender({ ...props, ...next });
	return { onclose, setIngress, rerender };
}

const save = () => fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
const radio = (label: string) => screen.getByRole<HTMLInputElement>('radio', { name: label });

beforeEach(() => {
	vi.clearAllMocks();
	setStore(snapshot({ managed: [managed()] }));
});
afterEach(() => cleanup());

describe('WgServerEditor: managed', () => {
	it('очищенный порт — поле пустое, «Укажите порт», запроса нет', async () => {
		const { onclose } = mount();
		const port = screen.getByLabelText<HTMLInputElement>(m.tunnels_card_port());
		await fireEvent.input(port, { target: { value: '' } });
		expect(port.value).toBe('');
		expect(screen.getByText(m.servers_port_required())).toBeTruthy();
		await save();
		expect(api.updateManagedServer).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
	});

	it.each(['0', '70000'])('порт %s — ошибка диапазона видна, запроса нет', async (value) => {
		const { onclose } = mount();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.tunnels_card_port()), { target: { value } });
		expect(screen.getByText(m.servers_port_range({ min: '1', max: '65535' }))).toBeTruthy();
		await save();
		expect(api.updateManagedServer).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('частичный сбой: окно открыто, сообщение видно, применённое при повторе не шлётся', async () => {
		// Порт применился (снимок с новым портом), NAT упал.
		api.updateManagedServer.mockResolvedValue(snapshot({ managed: [managed({ listenPort: 51830 })] }));
		api.setManagedServerNATMode.mockRejectedValueOnce(new Error('NAT занят'));
		const { onclose } = mount();

		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.tunnels_card_port()), {
			target: { value: '51830' },
		});
		await fireEvent.click(radio(m.servers_wg_nat_none()));
		await save();

		await waitFor(() => expect(screen.getByText(`${m.servers_wg_save_partial()}: NAT занят`)).toBeTruthy());
		expect(onclose).not.toHaveBeenCalled();
		expect(api.updateManagedServer).toHaveBeenCalledTimes(1);

		api.setManagedServerNATMode.mockResolvedValueOnce(
			snapshot({ managed: [managed({ listenPort: 51830, natMode: 'none' })] }),
		);
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalledTimes(1));
		expect(api.updateManagedServer).toHaveBeenCalledTimes(1);
		expect(api.setManagedServerNATMode).toHaveBeenCalledTimes(2);
	});

	it('упал первый же шаг — «Не сохранено», без «уже применённое осталось в силе»', async () => {
		api.setManagedServerNATMode.mockRejectedValueOnce(new Error('NAT занят'));
		const { onclose } = mount();
		await fireEvent.click(radio(m.servers_wg_nat_none()));
		await save();
		await waitFor(() => expect(screen.getByText(`${m.save_error_title()}: NAT занят`)).toBeTruthy());
		expect(screen.queryByText(`${m.servers_wg_save_partial()}: NAT занят`)).toBeNull();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('список политик ещё не пришёл или не прочитался — выбранная показана как есть', async () => {
		setStore(snapshot({ managed: [managed({ policy: 'Policy7' })] }));
		api.getManagedServerPolicies.mockImplementationOnce(() => new Promise(() => {}));
		mount();
		const field = () => screen.getByLabelText<HTMLButtonElement>(m.servers_policy_title());
		expect(field().textContent).toContain('Policy7');
		expect(field().textContent).not.toContain(m.servers_policy_missing({ policy: 'Policy7' }));
		cleanup();

		api.getManagedServerPolicies.mockRejectedValueOnce(new Error('rci'));
		mount();
		await waitFor(() => expect(api.getManagedServerPolicies).toHaveBeenCalledTimes(2));
		await new Promise((r) => setTimeout(r, 0));
		expect(field().textContent).toContain('Policy7');
		expect(field().textContent).not.toContain(m.servers_policy_missing({ policy: 'Policy7' }));
	});

	it('«Отмена» с правками спрашивает «Отменить изменения?»', async () => {
		const { onclose } = mount();
		await fireEvent.click(radio(m.servers_wg_nat_internet()));
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('без правок «Отмена» закрывает сразу', async () => {
		const { onclose } = mount();
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('переключатель «Обрабатывать правилами sing-box» пишет через setIngress по ref сервера', async () => {
		const { setIngress, onclose } = mount();
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.servers_wg_ingress_label()));
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(setIngress).toHaveBeenCalledWith('managed:Wireguard5', true);
	});

	it('движок firc — пояснение вместо переключателя', () => {
		mount({ engine: 'firc' });
		expect(screen.getByText(m.servers_card_ingress_firc_hint())).toBeTruthy();
		expect(screen.queryByLabelText(m.servers_wg_ingress_label())).toBeNull();
	});

	it('NAT + sing-box — предупреждение', () => {
		mount({ ingressRefs: ['managed:Wireguard5'] });
		expect(screen.getByText(m.servers_managed_nat_ingress_warning())).toBeTruthy();
	});

	// Сравнение — с сохранённым на момент открытия: чужая правка под открытым
	// окном не откатывается значением из черновика.
	it('политику сменили в другом месте, пока окно открыто, — её не откатывает', async () => {
		api.updateManagedServer.mockResolvedValue(snapshot({ managed: [managed({ listenPort: 51830 })] }));
		const { onclose } = mount();
		setStore(snapshot({ managed: [managed({ policy: 'Policy0' })] }));
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.tunnels_card_port()), {
			target: { value: '51830' },
		});
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(api.updateManagedServer).toHaveBeenCalledTimes(1);
		expect(api.setManagedServerPolicy).not.toHaveBeenCalled();
	});

	it('настройки sing-box прочитаны после открытия: переключатель закрыт до чтения, затем прочитанное не снимается', async () => {
		api.updateManagedServer.mockResolvedValue(snapshot({ managed: [managed({ listenPort: 51830 })] }));
		const { onclose, setIngress, rerender } = mount({ ingressLoaded: false, ingressRefs: [] });
		const toggle = () => screen.getByLabelText<HTMLInputElement>(m.servers_wg_ingress_label());
		expect(toggle().disabled).toBe(true);
		expect(screen.getByText(m.servers_wg_ingress_unread())).toBeTruthy();

		await rerender({ ingressLoaded: true, ingressRefs: ['managed:Wireguard5'] });
		expect(toggle().disabled).toBe(false);
		expect(toggle().checked).toBe(true);

		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.tunnels_card_port()), {
			target: { value: '51830' },
		});
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(setIngress).not.toHaveBeenCalled();
	});

	it('пояснение к режимам NAT — за «?»: все три режима с WAN IP, адресом роутера и подсетью', async () => {
		mount();
		await fireEvent.click(
			screen.getByRole('button', { name: m.ui_field_help_aria({ label: m.servers_wg_nat_mode() }) }),
		);
		const text = m.servers_wg_nat_help_internet({ wan: ' (203.0.113.7)', subnet: '10.8.0.X/24' });
		expect(screen.getByText((t) => t.includes(text))).toBeTruthy();
		expect(screen.getByText((t) => t.includes(m.servers_wg_nat_help_full({ wan: ' (203.0.113.7)', router: ' (192.168.1.1)' })))).toBeTruthy();
	});

	it('выбранной политики нет на роутере — она в списке с пометкой, а не пустота', async () => {
		setStore(snapshot({ managed: [managed({ policy: 'Gone' })] }));
		mount();
		// Список политик пришёл, сохранённая сменилась под окном на Policy0.
		await waitFor(() => expect(api.getManagedServerPolicies).toHaveBeenCalled());
		await new Promise((r) => setTimeout(r, 0));
		setStore(snapshot({ managed: [managed({ policy: 'Policy0' })] }));
		await tick();
		expect(screen.getByLabelText<HTMLButtonElement>(m.servers_policy_title()).textContent).toContain(
			m.servers_policy_missing({ policy: 'Gone' }),
		);
	});

	it('невалидный адрес для клиентов не отправляется', async () => {
		mount();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint()), {
			target: { value: 'not a host!' },
		});
		await save();
		expect(screen.getByText(m.servers_edit_endpoint_invalid())).toBeTruthy();
		expect(api.updateManagedServer).not.toHaveBeenCalled();
	});

	// Мутация: сравнивать адрес с сохранённым вместе с крайними пробелами.
	it.each([
		{ name: 'как есть', typed: 'not a host!' },
		{ name: 'с лишним пробелом', typed: 'not a host! ' },
	])('негодный адрес прежних версий ($name) не мешает править остальное', async ({ typed }) => {
		setStore(snapshot({ managed: [managed({ endpoint: 'not a host!' })] }));
		api.updateManagedServer.mockResolvedValue(snapshot({ managed: [managed()] }));
		mount();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint()), { target: { value: typed } });
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>('MTU'), { target: { value: '1300' } });
		await save();
		await waitFor(() => expect(api.updateManagedServer).toHaveBeenCalled());
		expect(api.updateManagedServer.mock.calls[0][1]).not.toHaveProperty('endpoint');
	});

	it('без адреса в поле — имя KeenDNS при прямом доступе, иначе WAN IP', async () => {
		const keen = (keenDnsDirect: boolean) => snapshot({ managed: [managed({ keenDnsDomain: 'me.keenetic.pro', keenDnsDirect })] });
		setStore(keen(false));
		mount();
		const field = () => screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint());
		expect(field().placeholder).toBe('203.0.113.7');
		setStore(keen(true));
		await waitFor(() => expect(field().placeholder).toBe('me.keenetic.pro'));
	});

	// Мутация: у нового сервера не спрашивать имя у соседних.
	it('новый сервер, поле адреса очистили — имя KeenDNS, оно одно на роутер', async () => {
		setStore(snapshot({ servers: [system({ keenDnsDomain: 'me.keenetic.pro', keenDnsDirect: true })] }));
		mount({ serverId: null });
		const field = screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint());
		await fireEvent.input(field, { target: { value: '' } });
		expect(field.placeholder).toBe('me.keenetic.pro');
	});

	// Мутация: подсказывать WAN IP, не зная имени KeenDNS.
	it('первый сервер, поле адреса очистили — подсказки нет: имя KeenDNS ещё неизвестно', async () => {
		setStore(snapshot({}));
		mount({ serverId: null });
		const field = screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint());
		await fireEvent.input(field, { target: { value: '' } });
		expect(field.placeholder).toBe('');
	});

	it.each([
		['пустое', ''],
		['меньше 1280', '1000'],
		['больше 1500', '99999'],
	])('MTU %s — ошибка у поля, запроса нет', async (_name, value) => {
		mount();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>('MTU'), { target: { value } });
		await save();
		expect(screen.getByText(m.servers_edit_mtu_range({ min: 1280, max: 1500 }))).toBeTruthy();
		expect(api.updateManagedServer).not.toHaveBeenCalled();
	});

	it('MTU вне диапазона уже в записи и не тронут — правка других полей сохраняется', async () => {
		setStore(snapshot({ managed: [managed({ mtu: 9000 })] }));
		api.updateManagedServer.mockResolvedValue(snapshot({ managed: [managed({ mtu: 9000, description: 'Дача' })] }));
		mount();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_edit_label_name()), {
			target: { value: 'Дача' },
		});
		expect(screen.queryByText(m.servers_edit_mtu_range({ min: 1280, max: 1500 }))).toBeNull();
		await save();
		await waitFor(() => expect(api.updateManagedServer).toHaveBeenCalled());
	});
});

describe('WgServerEditor: создание', () => {
	// Пустое место под спиннер слева от переключателя сдвигало строку
	// «Маскировка» вправо от полей (стенд).
	it('переключатели вровень с полями: без места под спиннер', () => {
		mount({ serverId: null, supportsAwg31: true });
		expect(screen.getByLabelText(m.servers_create_awg31())).toBeTruthy();
		expect(document.querySelectorAll('.toggle-group')).toHaveLength(3);
		expect(document.querySelector('.toggle-spinner-slot')).toBeNull();
	});

	it('MTU вне диапазона — сервер не создаётся', async () => {
		mount({ serverId: null });
		await waitFor(() =>
			expect(screen.getByLabelText<HTMLInputElement>(m.servers_edit_label_ip()).value).toBe('10.9.0.1'),
		);
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>('MTU'), { target: { value: '99999' } });
		await save();
		expect(screen.getByText(m.servers_edit_mtu_range({ min: 1280, max: 1500 }))).toBeTruthy();
		expect(api.createManagedServer).not.toHaveBeenCalled();
	});

	it.each([
		['не нашёлся в списке — только «Не сохранено»', [], 0],
		['нашёлся — предупреждение о маскировке', [{ interfaceName: 'Wireguard7', address: '10.9.0.1', listenPort: 51821 }], 1],
	])('маскировка не сверена, а сервер %s', async (_name, list, warnings) => {
		const warning = vi.spyOn(notifications, 'warning');
		api.createManagedServer.mockRejectedValue(Object.assign(new Error('asc'), { body: { code: 'ASC_UNVERIFIED' } }));
		api.getManagedServers.mockResolvedValue(list);
		const { onclose } = mount({ serverId: null });
		await waitFor(() =>
			expect(screen.getByLabelText<HTMLInputElement>(m.servers_edit_label_ip()).value).toBe('10.9.0.1'),
		);
		await save();
		await waitFor(() => expect(onclose.mock.calls.length + screen.queryAllByRole('alert').length).toBe(1));
		expect(onclose).toHaveBeenCalledTimes(warnings);
		expect(warning).toHaveBeenCalledTimes(warnings);
		warning.mockRestore();
	});

	it('подсказка свободного адреса, свободный порт, после сбоя — правка созданного', async () => {
		api.createManagedServer.mockResolvedValue({ interfaceName: 'Wireguard7' });
		api.setManagedServerNATMode.mockRejectedValueOnce(new Error('NAT занят'));
		const { onclose } = mount({ serverId: null });

		await waitFor(() =>
			expect(screen.getByLabelText<HTMLInputElement>(m.servers_edit_label_ip()).value).toBe('10.9.0.1'),
		);
		expect(screen.getByLabelText<HTMLInputElement>(m.tunnels_card_port()).value).toBe('51821');

		await fireEvent.click(radio(m.servers_wg_nat_none()));
		await save();
		await waitFor(() => expect(screen.getByText(`${m.servers_wg_save_partial()}: NAT занят`)).toBeTruthy());
		expect(onclose).not.toHaveBeenCalled();

		// Окно — уже правка созданного: create второй раз не идёт.
		api.setManagedServerNATMode.mockResolvedValueOnce(snapshot({}));
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(api.createManagedServer).toHaveBeenCalledTimes(1);
		expect(api.setManagedServerNATMode).toHaveBeenLastCalledWith('Wireguard7', 'none');
	});

	it('WAN IP пришёл после открытия — подставляется в нетронутый адрес для клиентов', async () => {
		const { rerender } = mount({ serverId: null, wanIP: '' });
		const endpoint = () => screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint());
		expect(endpoint().value).toBe('');
		await rerender({ wanIP: '198.51.100.4' });
		expect(endpoint().value).toBe('198.51.100.4');
	});

	it('WAN IP не определился — видимое предупреждение, пока адрес пуст', async () => {
		mount({ serverId: null, wanIP: '', wanFailed: true });
		expect(screen.getByText(m.servers_wg_wan_failed())).toBeTruthy();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint()), {
			target: { value: 'vpn.example.com' },
		});
		expect(screen.queryByText(m.servers_wg_wan_failed())).toBeNull();
	});

	// N1: настройки sing-box прочитаны уже при открытом окне создания; выбор
	// пользователя переживает create → частичный сбой → появление сервера в сторе.
	it('создание: sing-box прочитан поздно, выбор «вкл» доживает до повтора', async () => {
		api.createManagedServer.mockResolvedValue({ interfaceName: 'Wireguard7' });
		api.setManagedServerNATMode.mockRejectedValueOnce(new Error('NAT занят'));
		const { onclose, setIngress, rerender } = mount({ serverId: null, ingressLoaded: false });
		const toggle = () => screen.getByLabelText<HTMLInputElement>(m.servers_wg_ingress_label());
		expect(toggle().disabled).toBe(true);
		await rerender({ ingressLoaded: true });
		await waitFor(() => expect(toggle().disabled).toBe(false));
		await fireEvent.click(toggle());
		// NAT-шаг (раньше sing-box) падает на первой попытке.
		await fireEvent.click(radio(m.servers_wg_nat_none()));

		await save();
		await waitFor(() => expect(screen.getByText(`${m.servers_wg_save_partial()}: NAT занят`)).toBeTruthy());
		setStore(snapshot({ managed: [managed({ interfaceName: 'Wireguard7', natMode: 'full' })] }));
		await tick();
		expect(toggle().checked).toBe(true);

		api.setManagedServerNATMode.mockResolvedValueOnce(snapshot({}));
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(setIngress).toHaveBeenCalledWith('managed:Wireguard7', true);
	});

	it('маскировка включена сразу и правкой не считается: закрыть можно без вопроса', async () => {
		const { onclose } = mount({ serverId: null });
		const gen = screen.getByLabelText<HTMLInputElement>(m.servers_create_gen_asc());
		expect(gen.checked).toBe(true);
		await fireEvent.click(gen);
		await fireEvent.click(gen);
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(onclose).toHaveBeenCalled();
	});

	it('AWG 3.1 без поддержки прошивки недоступен и назван причиной', () => {
		mount({ serverId: null });
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_create_awg31()).disabled).toBe(true);
		expect(screen.getByText(m.servers_create_awg31_unsupported())).toBeTruthy();
	});
});

describe('WgServerEditor: системный', () => {
	it('переключатели NAT и правил вровень с полями: без места под спиннер', () => {
		setStore(snapshot({ servers: [system()] }));
		mount({ kind: 'system', serverId: 'Wireguard0' });
		expect(screen.getByLabelText(m.servers_wg_nat_label())).toBeTruthy();
		expect(screen.getByLabelText(m.servers_wg_ingress_label())).toBeTruthy();
		expect(document.querySelector('.toggle-spinner-slot')).toBeNull();
	});

	it('NAT и политика заблокированы, пока не прочитаны', () => {
		setStore(snapshot({ servers: [system({ natModeKnown: false, policyKnown: false })] }));
		mount({ kind: 'system', serverId: 'Wireguard0' });
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_wg_nat_label()).disabled).toBe(true);
		expect(screen.getByLabelText<HTMLButtonElement>(m.servers_policy_title()).disabled).toBe(true);
		expect(screen.getByText(m.servers_card_nat_unreadable())).toBeTruthy();
		expect(screen.getByText(m.servers_card_policy_unreadable())).toBeTruthy();
	});

	// I1: NAT не прочитан при открытии (в черновике заглушка «выкл»), потом
	// SSE принёс настоящее «вкл» — правка только адреса NAT не трогает.
	it('NAT прочитан после открытия — заглушка не отправляется', async () => {
		setStore(snapshot({ servers: [system({ natModeKnown: false, natMode: 'none' })] }));
		api.setWireguardServerEndpoint.mockResolvedValue(snapshot({ servers: [system({ endpoint: 'vpn.example.com' })] }));
		const { onclose } = mount({ kind: 'system', serverId: 'Wireguard0' });
		setStore(snapshot({ servers: [system({ natModeKnown: true, natMode: 'full' })] }));
		await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>(m.servers_wg_nat_label()).disabled).toBe(false));
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_wg_nat_label()).checked).toBe(true);
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint()), {
			target: { value: 'vpn.example.com' },
		});
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(api.setWireguardServerEndpoint).toHaveBeenCalledTimes(1);
		expect(api.setWireguardServerNATEnabled).not.toHaveBeenCalled();
	});

	it('политика прочитана после открытия — заглушка не отправляется', async () => {
		setStore(snapshot({ servers: [system({ policyKnown: false, policy: 'none' })] }));
		api.setWireguardServerEndpoint.mockResolvedValue(snapshot({ servers: [system()] }));
		const { onclose } = mount({ kind: 'system', serverId: 'Wireguard0' });
		setStore(snapshot({ servers: [system({ policyKnown: true, policy: 'Policy0' })] }));
		await waitFor(() => expect(screen.getByLabelText<HTMLButtonElement>(m.servers_policy_title()).disabled).toBe(false));
		// Показ — прочитанная политика, а не заглушка «по умолчанию».
		await waitFor(() =>
			expect(screen.getByLabelText<HTMLButtonElement>(m.servers_policy_title()).textContent).toContain('Policy0'),
		);
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint()), {
			target: { value: 'vpn.example.com' },
		});
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(api.setWireguardServerPolicy).not.toHaveBeenCalled();
	});

	it('правка NAT, а NAT стал нечитаем до «Сохранить» — окно открыто, сказано, что не отправлено', async () => {
		setStore(snapshot({ servers: [system()] }));
		const { onclose } = mount({ kind: 'system', serverId: 'Wireguard0' });
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.servers_wg_nat_label()));
		setStore(snapshot({ servers: [system({ natModeKnown: false, natMode: 'none' })] }));
		await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>(m.servers_wg_nat_label()).disabled).toBe(true));
		await save();
		const error = m.servers_wg_unsent_unread({ fields: m.servers_wg_nat_label() });
		// Ничего не применилось — без «уже применённое осталось в силе».
		await waitFor(() => expect(screen.getByText(`${m.save_error_title()}: ${error}`)).toBeTruthy());
		expect(screen.queryByText(`${m.servers_wg_save_partial()}: ${error}`)).toBeNull();
		expect(onclose).not.toHaveBeenCalled();
		expect(api.setWireguardServerNATEnabled).not.toHaveBeenCalled();
	});

	it('NAT выключен — пояснение «без NAT»', async () => {
		setStore(snapshot({ servers: [system({ natMode: 'none' })] }));
		mount({ kind: 'system', serverId: 'Wireguard0' });
		await fireEvent.click(
			screen.getByRole('button', { name: m.ui_field_help_aria({ label: m.servers_wg_nat_label() }) }),
		);
		expect(screen.getByText(m.servers_card_nat_off_desc())).toBeTruthy();
	});

	it('NAT + sing-box — предупреждение', () => {
		setStore(snapshot({ servers: [system()] }));
		mount({ kind: 'system', serverId: 'Wireguard0', ingressRefs: ['iface:nwg0'] });
		expect(screen.getByText(m.servers_card_nat_ingress_warning())).toBeTruthy();
	});

	it('сохраняет endpoint, затем NAT', async () => {
		setStore(snapshot({ servers: [system()] }));
		api.setWireguardServerEndpoint.mockResolvedValue(snapshot({ servers: [system({ endpoint: 'vpn.example.com' })] }));
		api.setWireguardServerNATEnabled.mockResolvedValue(snapshot({ servers: [system()] }));
		const { onclose } = mount({ kind: 'system', serverId: 'Wireguard0' });
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_wg_row_endpoint()), {
			target: { value: 'vpn.example.com' },
		});
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.servers_wg_nat_label()));
		await save();
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(api.setWireguardServerEndpoint).toHaveBeenCalledWith('Wireguard0', 'vpn.example.com');
		expect(api.setWireguardServerNATEnabled).toHaveBeenCalledWith('Wireguard0', false);
	});
});
