// Таблица «Клиенты» сервера WireGuard: вид «Туннелей» (TunnelTable), сортировка
// по заголовкам, ⋮ со сбросом счётчика у наших серверов.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { peerSort } from '$lib/stores/peerSort';
import tableSource from '$lib/components/tunnels/table/TunnelTable.svelte?raw';
import { phoneBlock, phoneHidden, ruleFor } from '$lib/test-utils/cssRules';
import type { ManagedPeer, ManagedPeerStats, WireguardServerPeer } from '$lib/types';

const api = vi.hoisted(() => ({
	resetManagedPeerTraffic: vi.fn(),
	toggleManagedPeer: vi.fn(),
	deleteManagedPeer: vi.fn(),
	toggleSystemServerPeer: vi.fn(),
	deleteSystemServerPeer: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const servers = vi.hoisted(() => ({ applyMutationResponse: vi.fn() }));
vi.mock('$lib/stores/servers', () => ({ servers }));

import WgClientsTable from './WgClientsTable.svelte';

const fresh = { servers: [], managed: [], managedStats: {} };

function mp(over: Partial<ManagedPeer> = {}): ManagedPeer {
	return {
		publicKey: 'pk-phone',
		privateKey: 'sk',
		presharedKey: '',
		description: 'Телефон',
		tunnelIP: '10.8.0.2/32',
		enabled: true,
		...over,
	};
}

function ms(over: Partial<ManagedPeerStats> = {}): ManagedPeerStats {
	return {
		publicKey: 'pk-phone',
		endpoint: '5.18.20.11:40112',
		rxBytes: 1024 * 1024 * 3,
		txBytes: 1024 * 5,
		lastHandshake: new Date(Date.now() - 30_000).toISOString(),
		online: true,
		...over,
	};
}

function sp(over: Partial<WireguardServerPeer> = {}): WireguardServerPeer {
	return {
		publicKey: 'pk-sys',
		description: 'Ноутбук',
		endpoint: '',
		allowedIPs: ['172.16.6.2/32'],
		rxBytes: 0,
		txBytes: 0,
		lastHandshake: '',
		online: false,
		enabled: true,
		confAvailable: true,
		...over,
	};
}

function mountManaged(peers: ManagedPeer[], stats: ManagedPeerStats[] | null = []) {
	const props = { kind: 'managed' as const, serverId: 'Wireguard5', peers, stats, onadd: vi.fn(), onedit: vi.fn(), onconf: vi.fn() };
	render(WgClientsTable, { props });
	return props;
}

function mountSystem(peers: WireguardServerPeer[]) {
	const props = { kind: 'system' as const, serverId: 'Wireguard0', peers, onadd: vi.fn(), onedit: vi.fn(), onconf: vi.fn() };
	render(WgClientsTable, { props });
	return props;
}

const table = () => screen.getByRole('table');
const headers = () => within(table()).getAllByRole('columnheader').map((h) => h.textContent?.replace(/[↑↓↕]/g, '').trim());
const names = () => [...table().querySelectorAll('tbody .col-name')].map((c) => c.textContent?.trim());

async function openMenu(rowName: string) {
	const row = screen.getByText(rowName).closest('tr')!;
	await fireEvent.click(within(row).getByRole('button', { name: m.tunnels_row_menu() }));
}
const menuItems = () => screen.getAllByRole('menuitem').map((i) => i.textContent?.trim());

beforeEach(() => {
	vi.clearAllMocks();
	// Сортировка хранится между тестами: asc → desc → без сортировки.
	for (let i = 0; i < 2 && get(peerSort).sortBy; i++) peerSort.toggleSort(get(peerSort).sortBy!);
});
afterEach(() => cleanup());

describe('WgClientsTable: вид', () => {
	it('заголовок «Клиенты» и «Добавить клиента»', async () => {
		const props = mountManaged([mp()]);
		expect(screen.getByRole('heading', { name: new RegExp(`^${m.servers_wg_clients_title()}`) })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_peer_add_title() }));
		expect(props.onadd).toHaveBeenCalledTimes(1);
	});

	it('колонки: Клиент · Адрес · Получено / отправлено · Последнее рукопожатие · Откуда', () => {
		mountManaged([mp()], [ms()]);
		expect(headers().filter(Boolean)).toEqual([
			m.servers_wg_col_client(),
			m.servers_wg_col_address(),
			m.servers_wg_col_traffic(),
			m.servers_wg_col_handshake(),
			m.servers_wg_col_from(),
		]);
	});

	it('строка: адрес без /32, получено / отправлено, откуда, точка активности', () => {
		mountManaged([mp()], [ms()]);
		const row = screen.getByText('Телефон').closest('tr')!;
		expect(within(row).getByText('10.8.0.2')).toBeTruthy();
		expect(row.textContent).toMatch(/3.*\/.*5/);
		expect(within(row).getByText('5.18.20.11:40112')).toBeTruthy();
		expect(within(row).getByRole('img', { name: m.tunnels_activity_online() })).toBeTruthy();
	});

	it('телефон: адрес и «Откуда» остаются в раскладке, не скрыты', () => {
		mountManaged([mp()], [ms()]);
		const tr = screen.getByText('Телефон').closest('tr')!;
		for (const text of ['10.8.0.2', '5.18.20.11:40112']) {
			const td = within(tr).getByText(text).closest('td')!;
			expect(phoneHidden(tableSource, tr)).not.toContain(td);
			expect(ruleFor(phoneBlock(tableSource), '.col-phone', td)).toMatch(/nowrap/);
		}
	});

	it('без статистики — прочерки, точка «нет активности»', () => {
		mountManaged([mp()], []);
		const row = screen.getByText('Телефон').closest('tr')!;
		expect(within(row).getByRole('img', { name: m.tunnels_activity_offline() })).toBeTruthy();
		expect(row.querySelector('.col-traffic')?.textContent?.trim()).toBe('—');
	});

	it('выключенный клиент — без точки активности даже при online', () => {
		mountManaged([mp({ enabled: false })], [ms({ online: true })]);
		const row = screen.getByText('Телефон').closest('tr')!;
		expect(within(row).getByRole('img', { name: m.tunnels_activity_offline() })).toBeTruthy();
	});

	it('«Откуда» видна на телефоне', () => {
		mountManaged([mp()], [ms()]);
		const cell = screen.getByText('5.18.20.11:40112').closest('td')!;
		expect(cell.classList.contains('col-phone')).toBe(true);
	});

	it('«Адрес» виден на телефоне', () => {
		mountManaged([mp()], [ms()]);
		const cell = screen.getByText('10.8.0.2').closest('td')!;
		expect(cell.classList.contains('col-phone')).toBe(true);
	});

	it('в заголовке — сколько на связи из скольких; без статистики — только всего', () => {
		mountManaged([mp(), mp({ publicKey: 'pk-2', description: 'Ноутбук' })], [ms()]);
		expect(screen.getByText(m.servers_wg_clients_online({ online: 1, total: 2 }))).toBeTruthy();
		cleanup();
		mountManaged([mp()], null);
		expect(screen.getByText(m.servers_wg_clients_total({ total: 1 }))).toBeTruthy();
	});

	it('пустая — «Клиентов нет» без таблицы', () => {
		mountManaged([]);
		expect(screen.getByText(m.servers_wg_clients_empty()).closest('.kv-plate')).not.toBeNull();
		expect(screen.queryByRole('table')).toBeNull();
	});
});

describe('WgClientsTable: сортировка', () => {
	const peers = [
		mp({ publicKey: 'a', description: 'Бета', tunnelIP: '10.8.0.10/32' }),
		mp({ publicKey: 'b', description: 'Альфа', tunnelIP: '10.8.0.9/32' }),
		mp({ publicKey: 'c', description: 'Гамма', tunnelIP: '10.8.0.3/32' }),
	];
	const stats = [
		ms({ publicKey: 'a', rxBytes: 10, txBytes: 0 }),
		ms({ publicKey: 'b', rxBytes: 300, txBytes: 0 }),
		ms({ publicKey: 'c', rxBytes: 20, txBytes: 0 }),
	];

	it('по заголовку «Клиент»: ↑, затем ↓', async () => {
		mountManaged(peers, stats);
		expect(names()).toEqual(['Бета', 'Альфа', 'Гамма']);
		const btn = within(table()).getByRole('button', { name: new RegExp(m.servers_wg_col_client()) });
		await fireEvent.click(btn);
		expect(names()).toEqual(['Альфа', 'Бета', 'Гамма']);
		await fireEvent.click(btn);
		expect(names()).toEqual(['Гамма', 'Бета', 'Альфа']);
	});

	it('по «Адрес» — численно, а не строкой', async () => {
		mountManaged(peers, stats);
		await fireEvent.click(within(table()).getByRole('button', { name: new RegExp(m.servers_wg_col_address()) }));
		expect(names()).toEqual(['Гамма', 'Альфа', 'Бета']);
	});

	it('по «Получено / отправлено»', async () => {
		mountManaged(peers, stats);
		await fireEvent.click(within(table()).getByRole('button', { name: new RegExp(m.servers_wg_col_traffic()) }));
		expect(names()).toEqual(['Бета', 'Гамма', 'Альфа']);
	});
});

describe('WgClientsTable: меню', () => {
	it('managed: Конфигурация и QR · Изменить · Сбросить счётчик · Удалить', async () => {
		const props = mountManaged([mp()], [ms()]);
		await openMenu('Телефон');
		expect(menuItems()).toEqual([
			m.servers_wg_peer_menu_conf(),
			m.common_edit(),
			m.servers_wg_peer_menu_reset(),
			m.common_delete(),
		]);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_wg_peer_menu_conf() }));
		expect(props.onconf).toHaveBeenCalledWith('pk-phone');
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_edit() }));
		expect(props.onedit).toHaveBeenCalledWith('pk-phone');
	});

	it('системный — без «Сбросить счётчик»', async () => {
		mountSystem([sp()]);
		await openMenu('Ноутбук');
		expect(menuItems()).toEqual([m.servers_wg_peer_menu_conf(), m.common_edit(), m.common_delete()]);
	});

	it('«Сбросить счётчик»: подтверждение → resetManagedPeerTraffic → applyMutationResponse', async () => {
		api.resetManagedPeerTraffic.mockResolvedValue(fresh);
		mountManaged([mp()], [ms()]);
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_wg_peer_menu_reset() }));
		expect(api.resetManagedPeerTraffic).not.toHaveBeenCalled();
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.servers_wg_peer_menu_reset() }));
		await waitFor(() => expect(api.resetManagedPeerTraffic).toHaveBeenCalledWith('Wireguard5', 'pk-phone'));
		await waitFor(() => expect(servers.applyMutationResponse).toHaveBeenCalledWith(fresh));
	});

	it('«Удалить» системного: подтверждение → deleteSystemServerPeer', async () => {
		api.deleteSystemServerPeer.mockResolvedValue(fresh);
		mountSystem([sp()]);
		await openMenu('Ноутбук');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.deleteSystemServerPeer).toHaveBeenCalledWith('Wireguard0', 'pk-sys'));
		expect(servers.applyMutationResponse).toHaveBeenCalledWith(fresh);
	});

	it('переключатель managed-клиента — toggleManagedPeer с обратным значением', async () => {
		api.toggleManagedPeer.mockResolvedValue(fresh);
		mountManaged([mp({ enabled: true })], [ms()]);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Телефон' }));
		await waitFor(() => expect(api.toggleManagedPeer).toHaveBeenCalledWith('Wireguard5', 'pk-phone', false));
		expect(servers.applyMutationResponse).toHaveBeenCalledWith(fresh);
	});

	it('системный клиент: адрес из allowedIPs, статистика из самого пира', () => {
		mountSystem([sp({ online: true, endpoint: '1.2.3.4:5' })]);
		const row = screen.getByText('Ноутбук').closest('tr')!;
		expect(within(row).getByText('172.16.6.2')).toBeTruthy();
		expect(within(row).getByText('1.2.3.4:5')).toBeTruthy();
		expect(within(row).getByRole('img', { name: m.tunnels_activity_online() })).toBeTruthy();
	});
});

describe('WgClientsTable: «Откуда» у ни разу не подключавшегося', () => {
	it.each(['0.0.0.0:0', '[::]:0', ':0'])('системный пир с %s — прочерк', (endpoint) => {
		mountSystem([sp({ endpoint })]);
		const row = screen.getByText('Ноутбук').closest('tr')!;
		expect(within(row).queryByText(endpoint)).toBeNull();
	});

	it('managed-клиент с 0.0.0.0:0 — прочерк', () => {
		mountManaged([mp()], [ms({ endpoint: '0.0.0.0:0' })]);
		const row = screen.getByText('Телефон').closest('tr')!;
		expect(within(row).queryByText('0.0.0.0:0')).toBeNull();
	});
});

describe('WgClientsTable: поиск', () => {
	const peers = [
		mp({ publicKey: 'a', description: 'Телефон Анны', tunnelIP: '10.8.0.2/32' }),
		mp({ publicKey: 'b', description: 'Ноутбук', tunnelIP: '10.8.0.15/32' }),
	];
	const search = () => screen.getByRole<HTMLInputElement>('searchbox', { name: m.servers_wg_clients_search_aria() });

	it('по имени, без учёта регистра', async () => {
		mountManaged(peers);
		await fireEvent.input(search(), { target: { value: 'анны' } });
		expect(names()).toEqual(['Телефон Анны']);
	});

	it('по адресу', async () => {
		mountManaged(peers);
		await fireEvent.input(search(), { target: { value: '0.15' } });
		expect(names()).toEqual(['Ноутбук']);
	});

	it('ничего не найдено — своя плашка, не «Клиентов нет»', async () => {
		mountManaged(peers);
		await fireEvent.input(search(), { target: { value: 'планшет' } });
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.getByText(m.servers_wg_clients_not_found({ query: 'планшет' }))).toBeTruthy();
		expect(screen.queryByText(m.servers_wg_clients_empty())).toBeNull();
	});

	it('клиентов нет — поля поиска нет', () => {
		mountManaged([]);
		expect(screen.queryByRole('searchbox')).toBeNull();
	});

	it('у системного сервера тоже', async () => {
		mountSystem([sp(), sp({ publicKey: 'pk-2', description: 'Планшет', allowedIPs: ['172.16.6.3/32'] })]);
		await fireEvent.input(search(), { target: { value: 'планш' } });
		expect(names()).toEqual(['Планшет']);
	});
});
