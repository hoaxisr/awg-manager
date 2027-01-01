import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { TunnelTarget } from './api';
import { TARGETS, parseTargets } from './fixtures.test-helper';
import ForeignWarp from './ForeignWarp.svelte';
import { warpRows } from './rows';
import { createFreeVpnState } from './state.svelte';
import { dialogText, fakeServer, openWindow, press, settle, type Server } from './windows.test-helper';

vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

const ADOPT = 'Менять сервер автоматически';
const RELEASE = 'Не менять сервер автоматически';

let server: Server;
const [own] = parseTargets(TARGETS).targets;
const foreign = (over: Partial<TunnelTarget> = {}): TunnelTarget => ({
	...own,
	id: 't-file',
	name: 'WARP дача',
	endpoint: '162.159.192.5:2408',
	owned: false,
	...over,
});
/** Ядро и модуль после принятия: туннель свой. */
const adopted = () => foreign({ owned: true, adopted: true });

function setup(extra: TunnelTarget[] = [foreign()]): void {
	server = fakeServer();
	server.targets.targets = [own, ...extra.map((t) => ({ ...t }))];
}

async function open(hidden = false) {
	const st = createFreeVpnState();
	await st.reload();
	await st.reloadTunnels();
	return { st, ...render(ForeignWarp, { props: { st, hidden } }) };
}

const posted = () => server.sent.map(([path, body]) => [path, body]);
async function confirmAdopt() {
	await press(ADOPT);
	await press('Включить');
}

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

describe('«Другие туннели WARP»', () => {
	it('в списке только WARP, который страница не ведёт', async () => {
		setup([
			foreign(),
			foreign({ id: 't-own', name: 'свой', owned: true }),
			foreign({ id: 't-pr', name: 'протон', isProton: true }),
			foreign({ id: 't-wg', name: 'обычный', isWarp: false }),
		]);
		await open();
		const rows = within(screen.getByRole('table')).getAllByRole('row');
		expect(rows.map((r) => r.textContent!.replace(/\s+/g, ' ').trim())).toEqual([`WARP дача162.159.192.5:2408${ADOPT}`]);
	});

	it('пустой список — блока нет; на странице одного подключения — тоже', async () => {
		setup([]);
		await open();
		expect(document.body.textContent!.trim()).toBe('');
		cleanup();
		setup();
		await open(true);
		expect(document.body.textContent!.trim()).toBe('');
	});

	it('«Включить» — после согласия и одним запросом', async () => {
		setup();
		server.replies['/adopt'] = () => {
			server.targets.targets = [own, adopted()];
			return { tunnelId: 't-file' };
		};
		await open();
		await press(ADOPT);
		expect(dialogText()).toContain('Ключ и адрес останутся из файла');
		expect(posted()).toEqual([]);
		await press('Включить');
		expect(posted()).toEqual([['/adopt', { tunnelId: 't-file', enabled: true }]]);
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('без аккаунта сначала регистрация', async () => {
		setup();
		server.state = { ...server.state, account: null };
		await open();
		await confirmAdopt();
		expect(posted().map(([path]) => path)).toEqual(['/account/register', '/adopt']);
	});

	it('пока ответа нет, ссылка занята', async () => {
		setup([foreign(), foreign({ id: 't-2', name: 'WARP офис' })]);
		const real = globalThis.fetch;
		vi.stubGlobal('fetch', (url: string, init?: RequestInit) => (url.endsWith('/adopt') ? new Promise(() => {}) : real(url, init)));
		await open();
		screen.getAllByRole<HTMLButtonElement>('button', { name: ADOPT })[0].click();
		await tick();
		await press('Включить');
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Включаем…' }).disabled).toBe(true);
		expect(screen.getByRole<HTMLButtonElement>('button', { name: ADOPT }).disabled).toBe(true);
	});

	it('ключа нет — сказано, и «Повторить» снова шлёт включение', async () => {
		setup();
		let keyError: object | undefined = { code: 'freevpn.key_in_use', message: 'дословно' };
		server.replies['/adopt'] = () => {
			server.targets.targets = [own, adopted()];
			return { tunnelId: 't-file', keyError };
		};
		await open();
		await confirmAdopt();
		expect(screen.getByRole('alert').textContent).toMatch(/«WARP дача».*искать новый сервер пока нечем/s);
		expect(screen.getByRole('alert').textContent).toContain('Аккаунт уже занят другим подключением. Сервер начнёт меняться, когда ключ появится.');
		keyError = undefined;
		await press('Повторить');
		expect(posted().filter(([path]) => path === '/adopt')).toEqual(Array(2).fill(['/adopt', { tunnelId: 't-file', enabled: true }]));
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('туннель занят другим — сказано кем, а не «настройки изменились»', async () => {
		setup();
		const { notifications } = await import('$lib/stores/notifications');
		const error = vi.spyOn(notifications, 'error');
		server.refused['/adopt'] = { code: 'freevpn.conflict', details: { holder: 'policies' } };
		await open();
		await confirmAdopt();
		expect(error).toHaveBeenCalledWith('Этим туннелем уже управляет другой раздел панели.');
		error.mockRestore();
	});
});

describe('принятое подключение', () => {
	it('своего аккаунта у него нет', () => {
		setup();
		const [row] = warpRows([adopted()], [], server.state, []);
		expect([row.account, row.adopted, row.ownAccount]).toEqual([null, true, false]);
	});

	it('отмена — после согласия, туннель остаётся', async () => {
		setup();
		const [row] = warpRows([adopted()], [], server.state, []);
		await openWindow('release', row.id, [row]);
		expect(dialogText()).toContain('Сервер останется нынешним');
		expect(server.sent).toEqual([]);
		await press('Не менять');
		await settle();
		expect(posted()).toEqual([['/adopt', { tunnelId: 't-file', enabled: false }]]);
		expect(screen.queryByRole('dialog')).toBeNull();
	});
});
