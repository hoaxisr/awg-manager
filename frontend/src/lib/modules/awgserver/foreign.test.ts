// «Созданы в Keenetic» под списком серверов и принятие под управление (B33).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
import { goto } from '$app/navigation';
import { event } from '$lib/test-utils/coreStream';
import { row, router } from './pages.test-helper';
import ServersPage from './ServersPage.svelte';
import type { ForeignServer } from './types';

const BUILTIN: ForeignServer = {
	ndms: 'Wireguard0',
	name: 'Wireguard VPN Server',
	subnet: '172.16.82.1/24',
	port: 41495,
	peers: 3,
	awg: false,
	state: 'running',
	builtin: true,
};
const HAND: ForeignServer = { ...BUILTIN, ndms: 'Wireguard2', name: 'Дача', subnet: undefined, port: undefined, peers: 1, awg: true, state: 'stopped', builtin: false };

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

async function open(gets: Record<string, unknown> = { '/servers': [row({ mode: 'wireguard' })], '/foreign': [BUILTIN, HAND] }) {
	const server = router(gets);
	render(ServersPage);
	await vi.advanceTimersByTimeAsync(0);
	return server;
}
const line = (name: string) => screen.getByText(name, { selector: 'td' , exact: false }).closest('tr')!;
const words = (name: string) => line(name).textContent!.replace(/\s+/g, ' ');
const heading = () => screen.queryByRole('heading', { name: 'Созданы в Keenetic' });
const press = async (name: string, from: HTMLElement = document.body) => {
	await fireEvent.click(within(from).getByRole('button', { name }));
	await vi.advanceTimersByTimeAsync(0);
};
const dialog = () => screen.queryByRole('dialog');

describe('серверы, созданные в Keenetic', () => {
	it('строки: номер, адрес, вид, состояние, клиенты и порт', async () => {
		await open();
		for (const text of ['Wireguard0 · 172.16.82.1/24 · WireGuard', 'Работает', '3', '41495'])
			expect(words('Wireguard VPN Server')).toContain(text);
		for (const text of ['Wireguard2 · AmneziaWG', 'Выключен', '1', '—']) expect(words('Дача')).toContain(text);
		// Принятый обычный WireGuard в общем списке подписан так же.
		expect(screen.getByRole('link', { name: 'Дом' }).closest('tr')!.textContent!.replace(/\s+/g, ' ')).toContain('10.8.0.1/24 · WireGuard');
	});

	it('виден и без своих серверов', async () => {
		await open({ '/servers': [], '/foreign': [HAND] });
		expect(screen.getByText('Серверов пока нет')).toBeTruthy();
		expect(heading()).toBeTruthy();
	});

	it('пусто — раздела нет; появившийся по событию — есть', async () => {
		const server = await open({ '/servers': [row()] });
		expect(heading()).toBeNull();
		server.gets['/foreign'] = [HAND];
		await event('awgserver.servers');
		expect(words('Дача')).toContain('Wireguard2');
	});

	it('список не прочитан — свои серверы на месте, «Повторить» читает заново', async () => {
		const server = await open({ '/servers': [row()], '/foreign': undefined });
		delete server.gets['/foreign'];
		await event('awgserver.servers');
		expect(screen.getByRole('alert').textContent).toContain('Серверы из Keenetic не прочитаны');
		expect(screen.getByRole('link', { name: 'Дом' })).toBeTruthy();
		server.gets['/foreign'] = [HAND];
		await press('Повторить');
		expect(words('Дача')).toContain('Wireguard2');
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('принятие', () => {
	const ask = async (name: string) => {
		await press('Принять под управление', line(name));
		return dialog()!;
	};

	it('подтверждение называет сервер и порт; «Отмена» ничего не шлёт', async () => {
		const { sent } = await open();
		const window = await ask('Wireguard VPN Server');
		expect(window.textContent).toContain('Сервер «Wireguard VPN Server» появится');
		expect(window.textContent).toContain('Ключи, порт 41495, адреса');
		await press('Отмена', window);
		expect(dialog()).toBeNull();
		expect(sent).toEqual([]);
	});

	it('без порта — без порта; после успеха — на страницу принятого', async () => {
		const { sent, replies } = await open();
		replies['POST /adopt'] = [[201, { id: 's-9' }]];
		const window = await ask('Дача');
		expect(window.textContent).toContain('Ключи, адреса и все клиенты');
		expect(window.textContent).not.toContain('порт');
		await press('Принять', window);
		expect(sent).toEqual([['POST', '/adopt', { ndms: 'Wireguard2' }]]);
		expect(goto).toHaveBeenCalledWith('/servers/wireguard/s-9');
	});

	it('отказ — причина в окне, окно не закрывается', async () => {
		const { replies } = await open();
		replies['POST /adopt'] = [[409, { code: 'awgserver.not_adoptable', message: 'клиент «Ноутбук»: нет адреса' }]];
		const window = await ask('Дача');
		await press('Принять', window);
		expect(within(dialog()!).getByRole('alert').textContent).toContain('клиент «Ноутбук»: нет адреса');
		expect(goto).not.toHaveBeenCalled();
	});
});
