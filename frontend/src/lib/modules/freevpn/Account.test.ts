import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import AccountCard from './AccountCard.svelte';
import { row } from './rows.test-helper';
import { createFreeVpnState } from './state.svelte';
import { WarpWindows } from './warpWindows.svelte';
import { dialogText as text, fakeServer, openWindow, press, settle, type Server } from './windows.test-helper';

let server: Server;

async function card(account: object | null = {}) {
	server.state = { ...server.state, account: account && { ...server.state.account!, ...account } };
	const st = createFreeVpnState();
	await st.reload();
	const windows = new WarpWindows(st);
	return { windows, ...render(AccountCard, { props: { st, windows, busy: false } }) };
}
const links = () => screen.queryAllByRole('button').map((b) => b.textContent!.trim());
const key = (value: string) => fireEvent.input(screen.getByLabelText('Ключ'), { target: { value } });
const pickFile = async (content: string) => {
	await fireEvent.change(screen.getByTestId('file-link'), { target: { files: [new File([content], 'wgcf-account.toml')] } });
	await settle();
};

beforeEach(() => {
	server = fakeServer();
});
afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

describe('«Ключ WARP+»', () => {
	it('goes without tunnelId for the main account', async () => {
		const { windows } = await openWindow('license', 't-plcaaa');
		await key(' abc ');
		await press(m.common_save());
		expect(server.posts('/account/license')).toEqual([{ license: 'abc' }]);
		expect(windows.current).toBeNull();
	});

	it('names the tunnel when the connection has its own account, and shows the refusal', async () => {
		server.refused['/account/license'] = { code: 'freevpn.license_device_limit' };
		await openWindow('license', 't-plcaaa', [row({ ownAccount: true })]);
		await key('abc');
		await press(m.common_save());
		expect(server.posts('/account/license')).toEqual([{ license: 'abc', tunnelId: 't-plcaaa' }]);
		expect(text()).toContain(m.m_freevpn_err_license_device_limit());
	});

	it('closes with its connection instead of turning to the main account', async () => {
		await openWindow('license', 't-gone');
		expect(screen.queryByRole('dialog')).toBeNull();
	});
});

describe('аккаунт без подключений', () => {
	it('with no account only offers to load one', async () => {
		const { windows } = await card(null);
		expect(links()).toEqual(['У меня уже есть аккаунт']);
		await press('У меня уже есть аккаунт');
		expect(windows.current?.name).toBe('import');
	});

	it('shows the account with its actions; no key without a token', async () => {
		const { container } = await card();
		expect(container.textContent).toContain('Бесплатный');
		expect(links()).toEqual(['Ввести ключ WARP+', 'Заменить новым', 'Загрузить из файла', 'Удалить']);
		cleanup();
		await card({ hasToken: false });
		expect(links()).toEqual(['Заменить новым', 'Загрузить из файла', 'Удалить']);
	});

	it.each([
		['Удалить', m.common_delete(), '/account/delete', {}],
		['Заменить новым', 'Заменить новым', '/account/register', { force: true }],
	])('«%s» asks first', async (link, confirm, path, body) => {
		await card();
		await press(link);
		expect(server.sent).toEqual([]);
		await fireEvent.click(screen.getAllByRole('button', { name: confirm }).at(-1)!);
		await settle();
		expect(server.sent).toEqual([[path, body]]);
	});

	it('names the connections that hold the account', async () => {
		server.refused['/account/delete'] = { code: 'freevpn.key_in_use', details: { tunnels: ['WARP HEL', 'Дача'] } };
		await card();
		await press('Удалить');
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_delete() }).at(-1)!);
		await settle();
		expect(JSON.stringify(get(notifications))).toContain('WARP HEL, Дача');
	});
});

describe('«Загрузить аккаунт»', () => {
	it('sends the chosen file and closes', async () => {
		const { windows } = await openWindow('import');
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Загрузить' }).disabled).toBe(true);
		await pickFile('access_token = 1');
		expect(text()).toContain('wgcf-account.toml');
		await press('Загрузить');
		await tick();
		expect(server.posts('/account/import')).toEqual([{ raw: 'access_token = 1' }]);
		expect(windows.current).toBeNull();
	});

	it('says the file is not an account', async () => {
		server.refused['/account/import'] = { code: 'freevpn.invalid_input' };
		await openWindow('import');
		await pickFile('что угодно');
		await press('Загрузить');
		expect(text()).toContain(m.m_freevpn_import_bad());
	});
});
