// Таблица «Клиенты» VLESS: вид «Туннелей», ⋮ — Поделиться · Автотуннель ·
// Скопировать UUID · Сменить отпечаток · Удалить; запросы строка делает сама.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { XrayClient } from '$lib/types';

const api = vi.hoisted(() => ({
	toggleXrayClient: vi.fn(),
	deleteXrayClient: vi.fn(),
	rotateXrayClientFP: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const clip = vi.hoisted(() => ({ copyToClipboard: vi.fn(async () => true) }));
vi.mock('$lib/utils/clipboard', () => clip);

import VlessClientsTable from './VlessClientsTable.svelte';

const UUID = '3f2a1111-2222-4333-8444-5555666691c0';

function client(over: Partial<XrayClient> = {}): XrayClient {
	return { id: UUID, remark: 'Телефон', enabled: true, created_at: '2026-12-01T00:00:00Z', ...over };
}

function mount(clients: XrayClient[]) {
	const props = { clients, onadd: vi.fn(), onshare: vi.fn(), onautotunnel: vi.fn(), onchanged: vi.fn() };
	render(VlessClientsTable, { props });
	return props;
}

async function openMenu(name: string) {
	const row = screen.getByText(name).closest('tr')!;
	await fireEvent.click(within(row).getByRole('button', { name: m.tunnels_row_menu() }));
}
const menuItems = () => screen.getAllByRole('menuitem').map((i) => i.textContent?.trim());

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('VlessClientsTable', () => {
	it('колонки Клиент · UUID; UUID сокращён', () => {
		mount([client()]);
		const headers = within(screen.getByRole('table'))
			.getAllByRole('columnheader')
			.map((h) => h.textContent?.trim())
			.filter(Boolean);
		expect(headers).toEqual([m.servers_wg_col_client(), 'UUID']);
		expect(screen.getByText('3f2a…91c0')).toBeTruthy();
	});

	it('нет клиентов — плашка, «Добавить клиента» работает', async () => {
		const props = mount([]);
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.getByText(m.servers_vless_clients_empty())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_vless_clients_add() }));
		expect(props.onadd).toHaveBeenCalledTimes(1);
	});

	it('⋮: Поделиться · Автотуннель · Скопировать UUID · Сменить отпечаток · Удалить', async () => {
		const props = mount([client()]);
		await openMenu('Телефон');
		expect(menuItems()).toEqual([
			m.servers_vless_menu_share(),
			m.servers_vless_menu_autotunnel(),
			m.servers_xray_copy_uuid(),
			m.servers_xray_rotate_fp(),
			m.common_delete(),
		]);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_vless_menu_share() }));
		expect(props.onshare).toHaveBeenCalledWith(expect.objectContaining({ id: UUID }));
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_vless_menu_autotunnel() }));
		expect(props.onautotunnel).toHaveBeenCalledWith(expect.objectContaining({ id: UUID }));
	});

	it('«Скопировать UUID» копирует полный UUID', async () => {
		mount([client()]);
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_xray_copy_uuid() }));
		await waitFor(() => expect(clip.copyToClipboard).toHaveBeenCalledWith(UUID));
	});

	it('«Сменить отпечаток»: подтверждение → rotateXrayClientFP → onchanged', async () => {
		api.rotateXrayClientFP.mockResolvedValue(client());
		const props = mount([client()]);
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_xray_rotate_fp() }));
		expect(api.rotateXrayClientFP).not.toHaveBeenCalled();
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.servers_xray_rotate_fp() }));
		await waitFor(() => expect(api.rotateXrayClientFP).toHaveBeenCalledWith(UUID));
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});

	it('«Удалить»: подтверждение → deleteXrayClient → onchanged', async () => {
		api.deleteXrayClient.mockResolvedValue({ success: true });
		const props = mount([client()]);
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.deleteXrayClient).toHaveBeenCalledWith(UUID));
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});

	it('сбой удаления — окно подтверждения остаётся, onchanged не зовётся', async () => {
		api.deleteXrayClient.mockRejectedValue(new Error('boom'));
		const props = mount([client()]);
		await openMenu('Телефон');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.deleteXrayClient).toHaveBeenCalled());
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(props.onchanged).not.toHaveBeenCalled();
	});

	it('переключатель — toggleXrayClient с обратным значением', async () => {
		api.toggleXrayClient.mockResolvedValue({ success: true });
		const props = mount([client({ enabled: true })]);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Телефон' }));
		await waitFor(() => expect(api.toggleXrayClient).toHaveBeenCalledWith(UUID, false));
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
	});
});
