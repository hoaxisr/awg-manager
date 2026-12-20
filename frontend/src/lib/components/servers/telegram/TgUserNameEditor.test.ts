// Окно имени пользователя Telegram: создание (имя + необязательный секрет)
// и переименование. Неизменённое окно просто закрывается; сбой оставляет окно.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { tgStatus, tgUser } from './tgFixtures.test-util';

const api = vi.hoisted(() => ({ tgWebProxyAction: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api }));
const notify = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: notify }));

import TgUserNameEditor from './TgUserNameEditor.svelte';

function mount(over: Record<string, unknown> = {}) {
	const props = { user: null, usersCount: 2, onclose: vi.fn(), onsaved: vi.fn(), ...over };
	render(TgUserNameEditor, { props });
	return props;
}

const nameInput = () => screen.getByLabelText<HTMLInputElement>(m.servers_tg_add_user_name_label());
const secretInput = () => screen.getByLabelText<HTMLInputElement>(m.tg_user_secret_optional_label());
const save = () => fireEvent.click(screen.getByRole('button', { name: m.common_save() }));

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('TgUserNameEditor: создание', () => {
	it('имя без пробелов по краям; пустой секрет не отправляется', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		const props = mount();
		expect(screen.getByRole('dialog', { name: m.servers_tg_add_user_title() })).toBeTruthy();
		await fireEvent.input(nameInput(), { target: { value: '  Телефон ' } });
		await save();
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith('create_user', { remark: 'Телефон' }));
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(props.onsaved).toHaveBeenCalled();
	});

	it('без имени — имя по умолчанию по числу пользователей', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		mount();
		await save();
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith('create_user', { remark: 'Пользователь 3' }));
	});

	it('неверный секрет — ошибка у поля, запроса нет; верный уходит', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		mount();
		await fireEvent.input(secretInput(), { target: { value: 'xyz' } });
		await save();
		expect(api.tgWebProxyAction).not.toHaveBeenCalled();
		expect(screen.getByText(m.tg_user_secret_error())).toBeTruthy();
		await fireEvent.input(secretInput(), { target: { value: 'AB'.repeat(16) } });
		await save();
		await waitFor(() =>
			expect(api.tgWebProxyAction).toHaveBeenCalledWith('create_user', { remark: 'Пользователь 3', secret: 'AB'.repeat(16) }),
		);
	});

	it('сбой — окно остаётся с сообщением', async () => {
		api.tgWebProxyAction.mockRejectedValue(new Error('limit'));
		const props = mount();
		await save();
		expect((await screen.findByRole('alert')).textContent).toContain('limit');
		expect(props.onclose).not.toHaveBeenCalled();
		expect(props.onsaved).not.toHaveBeenCalled();
	});
});

describe('TgUserNameEditor: переименование', () => {
	it('новое имя — update_user с обрезанным remark', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		const props = mount({ user: tgUser() });
		expect(screen.getByRole('dialog', { name: m.servers_tg_rename_user_title() })).toBeTruthy();
		expect(nameInput().value).toBe('Mom');
		expect(screen.queryByLabelText(m.tg_user_secret_optional_label())).toBeNull();
		await fireEvent.input(nameInput(), { target: { value: ' Папа  ' } });
		await save();
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith('update_user', { user_id: 'u1', remark: 'Папа' }));
		await waitFor(() => expect(props.onsaved).toHaveBeenCalled());
	});

	it('то же имя — окно закрывается без запроса', async () => {
		const props = mount({ user: tgUser() });
		await fireEvent.input(nameInput(), { target: { value: 'Mom ' } });
		await save();
		expect(api.tgWebProxyAction).not.toHaveBeenCalled();
		expect(props.onclose).toHaveBeenCalled();
	});

	it('пустое имя — ошибка у поля, запроса нет', async () => {
		const props = mount({ user: tgUser() });
		await fireEvent.input(nameInput(), { target: { value: '  ' } });
		await save();
		expect(api.tgWebProxyAction).not.toHaveBeenCalled();
		expect(screen.getByText(m.servers_tg_name_required())).toBeTruthy();
		expect(props.onclose).not.toHaveBeenCalled();
	});
});
