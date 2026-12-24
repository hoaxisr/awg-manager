// Раздел сервера WireGuard в виде роутера: заголовок с переключателем и
// плашкой состояния, строки «подпись — значение», ссылки-действия.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { ManagedServer, ManagedServerStats, WireguardServer } from '$lib/types';

const api = vi.hoisted(() => ({
	getManagedServerASC: vi.fn(async () => ({ jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0, h1: '1', h2: '2', h3: '3', h4: '4' })),
	deleteManagedServer: vi.fn(),
	setManagedServerEnabled: vi.fn(),
	restartManagedServer: vi.fn(async () => ({ id: 'x', accepted: true })),
	restartWireguardServer: vi.fn(async () => ({ id: 'x', accepted: true })),
	setWireguardServerEnabled: vi.fn(),
	getServerConfig: vi.fn(),
	getASCParams: vi.fn(),
	addManagedPeer: vi.fn(),
	getManagedPeerConf: vi.fn(async () => '[Interface]\nPrivateKey = sk\n'),
	getSystemServerPeerConf: vi.fn(async () => '[Interface]\n'),
	getSystemInfo: vi.fn(async () => ({ supportsExtendedASC: false, supportsHRanges: false })),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('qrcode', () => ({ default: { toDataURL: vi.fn(async () => 'data:image/png;base64,') } }));
const goto = vi.hoisted(() => vi.fn());
vi.mock('$app/navigation', () => ({ goto }));
vi.mock('$lib/stores/servers', async () => {
	const { writable } = await import('svelte/store');
	const s = writable({ data: null, status: 'fresh' });
	return {
		servers: { subscribe: s.subscribe, applyMutationResponse: vi.fn(), invalidate: vi.fn(), refetch: vi.fn() },
	};
});

import { servers } from '$lib/stores/servers';
import WgServerSection from './WgServerSection.svelte';

function managed(over: Partial<ManagedServer> = {}): ManagedServer {
	return {
		interfaceName: 'Wireguard5',
		description: 'Дом',
		address: '10.8.0.1',
		mask: '255.255.255.0',
		listenPort: 51820,
		endpoint: 'vpn.example.com',
		natMode: 'full',
		lanSegments: ['Home'],
		policy: 'Policy0',
		peers: [],
		...over,
	};
}

function system(over: Partial<WireguardServer> = {}): WireguardServer {
	return {
		id: 'Wireguard0',
		interfaceName: 'Wireguard0',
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

const up: ManagedServerStats = { status: 'up', peers: [] };
const down: ManagedServerStats = { status: 'down', peers: [] };

const common = {
	wanIP: '203.0.113.7',
	wanFailed: false,
	routerIP: '192.168.1.1',
	lanSegmentOptions: [{ value: 'Home', label: 'Домашняя сеть' }],
};

function mountManaged(stats: ManagedServerStats | null = up, server = managed(), over: Record<string, unknown> = {}) {
	const onconfigure = vi.fn();
	const props = { kind: 'managed' as const, server, stats, ...common, onconfigure, ...over };
	const view = render(WgServerSection, { props });
	return { onconfigure, rerender: (next: Record<string, unknown>) => view.rerender({ ...props, ...next }) };
}

function mountSystem(server = system(), onunmark = vi.fn()) {
	const onconfigure = vi.fn();
	render(WgServerSection, {
		props: { kind: 'system', server, ...common, onconfigure, onunmark },
	});
	return { onconfigure, onunmark };
}

const heading = () => screen.getByRole('heading', { level: 2 });
const link = (name: string) => screen.queryByRole('button', { name });

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('WgServerSection: managed', () => {
	it('заголовок: переключатель, название, плашка «Работает»', () => {
		mountManaged(up);
		const h = heading();
		expect(within(h).getByText('Дом')).toBeTruthy();
		expect(within(h).getByRole<HTMLInputElement>('checkbox').checked).toBe(true);
		expect(within(h).getByText(m.servers_wg_state_running())).toBeTruthy();
	});

	it('состояние неизвестно: плашка «неизвестно», переключатель недоступен, «Перезапустить»', () => {
		mountManaged(null);
		const h = heading();
		expect(within(h).getByText(m.servers_wg_state_unknown())).toBeTruthy();
		expect(within(h).getByRole<HTMLInputElement>('checkbox').disabled).toBe(true);
		expect(link(m.common_restart())).not.toBeNull();
	});

	it('остановлен: «Запустить» вместо «Перезапустить»', () => {
		mountManaged(down);
		expect(within(heading()).getByText(m.servers_wg_state_off())).toBeTruthy();
		expect(link(m.common_start())).not.toBeNull();
		expect(link(m.common_restart())).toBeNull();
	});

	it('строки: адрес и порт, адрес для клиентов, выход клиентов, политика, маскировка', async () => {
		mountManaged();
		expect(screen.getByText(m.servers_wg_row_address())).toBeTruthy();
		expect(screen.getByText(`10.8.0.1/24 · ${m.servers_wg_port({ port: 51820 })}`)).toBeTruthy();
		expect(screen.getByText(m.servers_wg_row_endpoint())).toBeTruthy();
		expect(screen.getByText('vpn.example.com:51820')).toBeTruthy();
		expect(screen.getByText(m.servers_wg_row_egress())).toBeTruthy();
		expect(screen.getByText(`${m.servers_wg_egress_full()} · ${m.servers_wg_egress_segments({ list: 'Домашняя сеть' })}`)).toBeTruthy();
		expect(screen.getByText(m.servers_policy_title())).toBeTruthy();
		expect(screen.getByText('Policy0')).toBeTruthy();
		expect(screen.getByText(m.tunnel_detail_tab_obfuscation(), { selector: '.kv-label' })).toBeTruthy();
		await waitFor(() => expect(screen.getByText('Jc 4')).toBeTruthy());
	});

	it('адрес для клиентов без endpoint — WAN IP страницы', () => {
		mountManaged(up, managed({ endpoint: '' }));
		expect(screen.getByText('203.0.113.7:51820')).toBeTruthy();
	});

	// Мутации: брать имя и при облачном доступе; не брать его вовсе.
	it.each([
		{ access: 'прямой', keenDnsDirect: true, host: 'me.keenetic.pro' },
		{ access: 'облачный', keenDnsDirect: false, host: '203.0.113.7' },
	])('без endpoint, доступ KeenDNS $access — адрес $host, как в .conf', ({ keenDnsDirect, host }) => {
		const keen = { endpoint: '', keenDnsDomain: 'me.keenetic.pro', keenDnsDirect };
		mountManaged(up, managed(keen));
		mountSystem(system(keen));
		expect(screen.getByText(`${host}:51820`)).toBeTruthy();
		expect(screen.getByText(`${host}:41495`)).toBeTruthy();
	});

	it('IPv6 в адресе для клиентов — в скобках', () => {
		mountManaged(up, managed({ endpoint: '2001:db8::1' }));
		expect(screen.getByText('[2001:db8::1]:51820')).toBeTruthy();
	});

	it('роутер ещё не показал новое состояние — переключатель уже в выбранном положении', async () => {
		api.setManagedServerEnabled.mockResolvedValue({ servers: [], managed: [managed()], managedStats: { Wireguard5: up } });
		mountManaged(up);
		await fireEvent.click(within(heading()).getByRole('checkbox'));
		await waitFor(() => expect(servers.applyMutationResponse).toHaveBeenCalled());
		expect(vi.mocked(servers.applyMutationResponse).mock.calls[0][0].managedStats.Wireguard5.status).toBe('down');
	});

	it('WAN IP не определился и endpoint пуст — «—» и пояснение, без «:порт»', () => {
		mountManaged(up, managed({ endpoint: '' }), { wanIP: '', wanFailed: true });
		expect(screen.getByText(m.servers_wg_wan_failed_short())).toBeTruthy();
		expect(screen.queryByText(':51820')).toBeNull();
	});

	// I2: каждое событие servers приносит новый объект сервера; ASC — запрос к NDMS.
	it('сводка маскировки не перечитывается на каждое обновление сервера', async () => {
		const { rerender } = mountManaged();
		await waitFor(() => expect(api.getManagedServerASC).toHaveBeenCalledTimes(1));
		await rerender({ server: managed({ peers: [] }), stats: { status: 'up', peers: [] } });
		await rerender({ server: managed({ policy: 'Policy1' }) });
		expect(api.getManagedServerASC).toHaveBeenCalledTimes(1);
	});

	it('ссылки «Настроить · Маскировка · Перезапустить · Удалить»', async () => {
		const { onconfigure } = mountManaged();
		const names = [...document.querySelectorAll('.kv-links .kv-link')].map((b) => b.textContent?.trim());
		expect(names).toEqual([
			m.servers_wg_configure(),
			m.tunnel_detail_tab_obfuscation(),
			m.common_restart(),
			m.common_delete(),
		]);
		await fireEvent.click(link(m.servers_wg_configure())!);
		expect(onconfigure).toHaveBeenCalledTimes(1);
	});

	it('«Маскировка» открывает окно, а не уходит на страницу', async () => {
		mountManaged();
		await fireEvent.click(link(m.tunnel_detail_tab_obfuscation())!);
		expect(await screen.findByText(m.servers_wg_obf_editor_title({ name: 'Дом' }))).toBeTruthy();
		expect(goto).not.toHaveBeenCalled();
	});

	it('таблица «Клиенты»: «Добавить клиента» открывает окно клиента', async () => {
		mountManaged();
		expect(screen.getByText(m.servers_wg_clients_empty())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_peer_add_title() }));
		expect(await screen.findByRole('dialog')).toBeTruthy();
		expect(screen.getByLabelText<HTMLInputElement>('Tunnel IP (CIDR)').value).toBe('10.8.0.2/32');
	});

	it('после «Добавить» сразу открыта конфигурация нового клиента с QR', async () => {
		api.addManagedPeer.mockResolvedValue({ publicKey: 'NEW=', description: 'Телефон', tunnelIP: '10.8.0.2/32', enabled: true });
		mountManaged();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_peer_add_title() }));
		await fireEvent.input(await screen.findByLabelText(m.servers_peer_label_desc()), { target: { value: 'Телефон' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_add() }));
		await waitFor(() => expect(api.getManagedPeerConf).toHaveBeenCalledWith('Wireguard5', 'NEW='));
		expect(await screen.findByText(m.servers_conf_title({ name: 'Телефон' }))).toBeTruthy();
		expect(await screen.findByAltText(m.servers_conf_qr_alt())).toBeTruthy();
	});

	it('клиент: «Конфигурация и QR» — готовый .conf нашего сервера', async () => {
		const peer = { publicKey: 'P=', privateKey: 'sk', presharedKey: '', description: 'phone', tunnelIP: '10.8.0.2/32', enabled: true };
		mountManaged(up, managed({ peers: [peer] }));
		const row = screen.getByText('phone').closest('tr')!;
		await fireEvent.click(within(row).getByRole('button', { name: m.tunnels_row_menu() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_wg_peer_menu_conf() }));
		await waitFor(() => expect(api.getManagedPeerConf).toHaveBeenCalledWith('Wireguard5', 'P='));
	});

	it('посторонний список доступа на интерфейсе — видимое предупреждение', () => {
		mountManaged(up, managed({ foreignAcls: ['_WEBADMIN'] }));
		expect(screen.getByText(m.servers_managed_foreign_acls({ acls: '_WEBADMIN' }))).toBeTruthy();
	});

	it('«Удалить» — с подтверждением', async () => {
		api.deleteManagedServer.mockResolvedValue({ servers: [], managed: [], managedStats: {} });
		mountManaged();
		await fireEvent.click(link(m.common_delete())!);
		expect(api.deleteManagedServer).not.toHaveBeenCalled();
		expect(await screen.findByText(m.servers_wg_delete_title({ name: 'Дом' }))).toBeTruthy();
		const dialog = screen.getAllByRole('dialog').at(-1)!;
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.deleteManagedServer).toHaveBeenCalledWith('Wireguard5'));
	});
});

describe('WgServerSection: системный', () => {
	it('заголовок: пометка «системный» и плашка состояния', () => {
		mountSystem(system({ enabledKnown: true, enabled: false }));
		const h = heading();
		expect(within(h).getByText(m.servers_wg_system_mark())).toBeTruthy();
		expect(within(h).getByText(m.servers_wg_state_off())).toBeTruthy();
	});

	it('встроенный: «Настроить · Перезапустить · Конфигурация по ключу», без «Снять пометку»', () => {
		mountSystem(system({ peers: [] }));
		const names = [...document.querySelectorAll('.kv-links .kv-link')].map((b) => b.textContent?.trim());
		expect(names).toEqual([m.servers_wg_configure(), m.common_restart(), m.servers_wg_conf_by_key()]);
	});

	it('остановленный — «Запустить»', () => {
		mountSystem(system({ enabledKnown: true, enabled: false, status: 'down' }));
		expect(link(m.common_start())).not.toBeNull();
		expect(link(m.common_restart())).toBeNull();
	});

	it('помеченный интерфейс — «Снять пометку»', async () => {
		const { onunmark } = mountSystem(system({ id: 'Wireguard3', builtIn: false, description: 'Мой' }));
		await fireEvent.click(link(m.servers_wg_unmark())!);
		expect(onunmark).toHaveBeenCalledWith('Wireguard3');
	});

	it('клиент без ключей у встроенного сервера — генератор по ключу, а не «недоступно»', async () => {
		api.getServerConfig.mockResolvedValue({
			publicKey: 'S=', listenPort: 41495, mtu: 1420, address: '172.16.6.1',
			peers: [{ publicKey: 'P=', description: 'phone', presharedKey: '', allowedIPs: [], address: '172.16.6.2' }],
		});
		api.getASCParams.mockResolvedValue(null);
		const peer = {
			publicKey: 'P=', description: 'phone', endpoint: '', rxBytes: 0, txBytes: 0,
			lastHandshake: '', online: false, enabled: true, allowedIPs: ['172.16.6.2/32'],
		};
		mountSystem(system({ peers: [peer], keenDnsDomain: 'me.keenetic.pro', keenDnsDirect: true }));
		const row = screen.getByText('phone').closest('tr')!;
		await fireEvent.click(within(row).getByRole('button', { name: m.tunnels_row_menu() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_wg_peer_menu_conf() }));
		await waitFor(() => expect(api.getServerConfig).toHaveBeenCalledWith('Wireguard0'));
		expect(await screen.findByText(m.servers_confgen_title({ peer: 'phone' }))).toBeTruthy();
		// Этот файл собирает панель, а не бэкенд: адрес тот же, что в .conf пира с ключами.
		expect(within(screen.getByRole('dialog')).getByText('me.keenetic.pro:41495')).toBeTruthy();
	});

	it('NAT не прочитан — строка говорит «неизвестно», а не «без NAT»', () => {
		mountSystem(system({ natModeKnown: false, natMode: 'none' }));
		expect(screen.getByText(m.servers_wg_egress_unknown())).toBeTruthy();
	});
});
