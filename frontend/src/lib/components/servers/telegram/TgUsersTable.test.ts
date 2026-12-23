// Таблица «Пользователи» Telegram: переключатель, имя, дата создания;
// ⋮ — Ссылки и QR · Переименовать · Удалить. Включение строка делает сама.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { TelegramUser } from '$lib/types';
import { tgStatus, tgUser } from './tgFixtures.test-util';

const api = vi.hoisted(() => ({ tgWebProxyAction: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api }));
const notify = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: notify }));

import TgUsersTable from './TgUsersTable.svelte';

function mount(users: TelegramUser[]) {
	const props = { users, onadd: vi.fn(), onreveal: vi.fn(), onrename: vi.fn(), ondelete: vi.fn(), onchanged: vi.fn() };
	render(TgUsersTable, { props });
	return props;
}

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('TgUsersTable', () => {
	it('колонки Пользователь · Создан', () => {
		mount([tgUser()]);
		const headers = within(screen.getByRole('table'))
			.getAllByRole('columnheader')
			.map((h) => h.textContent?.trim())
			.filter(Boolean);
		expect(headers).toEqual([m.servers_tg_col_user(), m.servers_tg_col_created()]);
		expect(screen.getByText('Mom')).toBeTruthy();
	});

	it('нет пользователей — плашка, «Добавить пользователя» работает', async () => {
		const props = mount([]);
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.getByText(m.tg_users_empty())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_tg_users_add() }));
		expect(props.onadd).toHaveBeenCalledTimes(1);
	});

	it('⋮: Ссылки и QR · Переименовать · Удалить', async () => {
		const u = tgUser();
		const props = mount([u]);
		const row = screen.getByText('Mom').closest('tr')!;
		await fireEvent.click(within(row).getByRole('button', { name: m.tunnels_row_menu() }));
		expect(screen.getAllByRole('menuitem').map((i) => i.textContent?.trim())).toEqual([
			m.servers_tg_menu_links(),
			m.servers_tg_user_rename(),
			m.common_delete(),
		]);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_tg_menu_links() }));
		expect(props.onreveal).toHaveBeenCalledWith(u);
	});

	it('переключатель — update_user с обратным enabled, затем onchanged', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		const props = mount([tgUser({ enabled: true })]);
		const row = screen.getByText('Mom').closest('tr')!;
		await fireEvent.click(within(row).getByRole('checkbox'));
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith('update_user', { user_id: 'u1', enabled: false }));
		await waitFor(() => expect(props.onchanged).toHaveBeenCalled());
		expect(notify.success).toHaveBeenCalledWith(m.servers_tg_user_disabled({ name: 'Mom' }));
	});

	it('сбой переключения — ошибка, onchanged не зовётся', async () => {
		api.tgWebProxyAction.mockRejectedValue(new Error('nope'));
		const props = mount([tgUser()]);
		await fireEvent.click(within(screen.getByText('Mom').closest('tr')!).getByRole('checkbox'));
		await waitFor(() =>
			expect(notify.error).toHaveBeenCalledWith(m.tunnels_stop_failed({ name: 'Mom', reason: m.failure_technical() }), { details: 'nope' }),
		);
		expect(props.onchanged).not.toHaveBeenCalled();
	});
});
