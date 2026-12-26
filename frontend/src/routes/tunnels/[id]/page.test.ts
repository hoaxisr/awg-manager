// Карточка туннеля: состояние — из живой строки списка, форма — из своего
// запроса; одно не должно портить другое.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';
import type { AWGTunnel, TunnelListItem } from '$lib/types';

type Nav = { willUnload?: boolean; type?: string; delta?: number; to: { url: URL } | null; cancel: () => void };

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		page: writable({ params: { id: 't1' }, url: new URL('http://router/tunnels/t1') }),
		list: writable<unknown>(null),
		goto: vi.fn(),
		refetch: vi.fn(),
		getTunnel: vi.fn(),
		update: vi.fn(),
		restart: vi.fn(),
		before: null as ((nav: unknown) => void) | null,
	};
});
vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({
	goto: h.goto,
	beforeNavigate: (cb: (nav: unknown) => void) => (h.before = cb),
}));
vi.mock('$lib/stores/legacyTunnels', async () => {
	const { writable } = await import('svelte/store');
	return {
		tunnels: {
			subscribe: h.list.subscribe, refetch: h.refetch, invalidate: vi.fn(),
			connectivityMap: writable(new Map()), unsettled: writable(new Set()), linkGeneration: () => 0, updateConnectivity: vi.fn(),
			start: vi.fn(), stop: vi.fn(), update: h.update, restart: h.restart,
		},
	};
});
vi.mock('$lib/api/client', () => ({
	api: {
		getTunnel: h.getTunnel,
		getSystemInfo: () => Promise.resolve({}),
		checkConnectivity: () => new Promise(() => {}),
	},
}));

// jsdom не знает ResizeObserver, а он нужен раскрытому списку.
vi.stubGlobal('ResizeObserver', class {
	observe() {}
	unobserve() {}
	disconnect() {}
});

import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import Page from './+page.svelte';

const info = (up: boolean) => ({ opkgTunExists: up, processRunning: up, interfaceUp: up }) as AWGTunnel['stateInfo'];
const tunnel = (over: Partial<AWGTunnel> = {}): AWGTunnel => ({
	id: 't1', name: 'NL', type: 'awg', enabled: true, defaultRoute: false, backend: 'kernel', state: 'running', stateInfo: info(true),
	interface: { privateKey: 'k', address: '10.0.0.2/32', mtu: 1280 } as AWGTunnel['interface'],
	peer: { publicKey: 'p', endpoint: 'nl.example:51820', allowedIPs: ['0.0.0.0/0'], persistentKeepalive: 25 },
	...over,
});
const row = (over: Partial<TunnelListItem> = {}): TunnelListItem => ({
	id: 't1', name: 'NL', type: 'awg', status: 'running', enabled: true, endpoint: '', address: '', backend: 'kernel',
	lastHandshake: new Date().toISOString(),
	pingCheck: { status: 'disabled', restartCount: 0, failCount: 0, failThreshold: 3 },
	...over,
});
const setList = (...rows: TunnelListItem[]) => h.list.set({ data: { tunnels: rows, external: [], system: [] }, status: 'fresh', error: null });

function navigate(to: string, over: Partial<Nav> = {}) {
	const nav: Nav = { type: 'link', to: { url: new URL(to, 'http://router') }, cancel: vi.fn(), ...over };
	h.before!(nav);
	return nav;
}
const nameField = () => screen.getByLabelText<HTMLInputElement>('Название туннеля');
const addressField = () => document.querySelector<HTMLInputElement>('#address-v4')!;
async function open() {
	render(Page);
	await waitFor(() => expect(nameField()).toBeTruthy());
}

beforeEach(() => {
	vi.clearAllMocks();
	h.before = null;
	h.page.set({ params: { id: 't1' }, url: new URL('http://router/tunnels/t1') });
	h.getTunnel.mockImplementation(async (id: string) => tunnel({ id }));
	setList(row());
});

describe('карточка туннеля: состояние', () => {
	it('выключили — stateInfo перечитан, адрес снова правится, введённое в форме цело', async () => {
		await open();
		expect(addressField().disabled).toBe(true);
		await fireEvent.input(nameField(), { target: { value: 'Новое имя' } });
		h.getTunnel.mockResolvedValue(tunnel({ name: 'С сервера', state: 'stopped', stateInfo: info(false) }));
		setList(row({ status: 'disabled', enabled: false }));
		await waitFor(() => expect(addressField().disabled).toBe(false));
		expect(nameField().value).toBe('Новое имя');
		// «Сохранить и перезапустить» — только у работающего.
		expect(screen.queryByRole('button', { name: /перезапустить/i })).toBeNull();
	});

	it('список не загрузился — сказано об этом, форма остаётся', async () => {
		h.list.set({ data: null, status: 'error', error: new TypeError('Failed to fetch') });
		await open();
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(screen.getByRole('alert').textContent).toContain('панель не отвечает');
		expect(h.refetch).toHaveBeenCalled();
	});

	it('открыли другой туннель, пока грузился первый, — запоздалый ответ его не подменяет', async () => {
		let first!: (t: AWGTunnel) => void;
		h.getTunnel.mockImplementation((id: string) =>
			id === 't1' ? new Promise((r) => (first = r)) : Promise.resolve(tunnel({ id, name: 'Второй' })),
		);
		render(Page);
		await waitFor(() => expect(h.getTunnel).toHaveBeenCalledWith('t1'));
		h.page.set({ params: { id: 't2' }, url: new URL('http://router/tunnels/t2') });
		await waitFor(() => expect(nameField().value).toBe('Второй'));
		first(tunnel({ name: 'Первый' }));
		await new Promise((r) => setTimeout(r, 0));
		expect(nameField().value).toBe('Второй');
	});
});

describe('карточка туннеля: несохранённые правки', () => {
	const question = () => screen.queryByText('Уйти без сохранения?');

	it('правок нет — уходим без вопроса', async () => {
		await open();
		expect(navigate('/servers').cancel).not.toHaveBeenCalled();
		expect(question()).toBeNull();
	});

	it('правки есть: «Остаться» оставляет, «Уйти без сохранения» ведёт туда, куда шли', async () => {
		await open();
		await fireEvent.input(nameField(), { target: { value: 'X' } });
		expect(navigate('/servers?tab=a').cancel).toHaveBeenCalled();
		await waitFor(() => expect(question()).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: 'Остаться' }));
		await waitFor(() => expect(question()).toBeNull());
		expect(h.goto).not.toHaveBeenCalled();
		expect(nameField().value).toBe('X');

		navigate('/servers?tab=a');
		await fireEvent.click(await screen.findByRole('button', { name: 'Уйти без сохранения' }));
		expect(String(h.goto.mock.calls[0][0])).toBe('http://router/servers?tab=a');
		// Повторный переход, который делает goto, уже не останавливаем.
		expect(navigate('/servers?tab=a').cancel).not.toHaveBeenCalled();
	});

	it('ушли без сохранения на другой туннель — о его правках спрашиваем снова', async () => {
		await open();
		await fireEvent.input(nameField(), { target: { value: 'X' } });
		navigate('/tunnels/t2');
		await fireEvent.click(await screen.findByRole('button', { name: 'Уйти без сохранения' }));
		h.getTunnel.mockImplementation(async (id: string) => tunnel({ id, name: 'Второй' }));
		h.page.set({ params: { id: 't2' }, url: new URL('http://router/tunnels/t2') });
		await waitFor(() => expect(nameField().value).toBe('Второй'));
		await fireEvent.input(nameField(), { target: { value: 'Y' } });
		expect(navigate('/servers').cancel).toHaveBeenCalled();
	});

	it('вернули поле к прежнему — вопроса нет', async () => {
		await open();
		await fireEvent.input(nameField(), { target: { value: 'X' } });
		await fireEvent.input(nameField(), { target: { value: 'NL' } });
		expect(navigate('/servers').cancel).not.toHaveBeenCalled();
	});

	it('вкладка карточки — не уход; закрытие вкладки браузера спрашивает браузер', async () => {
		await open();
		await fireEvent.input(nameField(), { target: { value: 'X' } });
		expect(navigate(`${get(h.page).url.pathname}?tab=routing`).cancel).not.toHaveBeenCalled();
		expect(navigate('/', { willUnload: true, to: null }).cancel).toHaveBeenCalled();
		expect(question()).toBeNull();
	});
});

describe('карточка туннеля: «Сохранить и перезапустить»', () => {
	const spies = {
		warning: vi.spyOn(notifications, 'warning'),
		success: vi.spyOn(notifications, 'success'),
		error: vi.spyOn(notifications, 'error'),
	};
	async function saveRestart() {
		await open();
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_header_save_restart() }));
	}

	it('предупреждения о правке показаны', async () => {
		h.update.mockResolvedValue(tunnel({ warnings: ['адрес пересекается с nwg3'] }));
		h.restart.mockResolvedValue(undefined);
		await saveRestart();
		await waitFor(() => expect(spies.success).toHaveBeenCalledWith(m.tunnel_detail_saved_restarted()));
		expect(spies.warning.mock.calls).toEqual([['адрес пересекается с nwg3']]);
		expect(h.restart).toHaveBeenCalledWith('t1');
	});

	it('перезапуск не удался — видно, что правка сохранена', async () => {
		h.update.mockResolvedValue(tunnel());
		h.restart.mockRejectedValue(new Error('нет маршрута до eth3'));
		await saveRestart();
		await waitFor(() => expect(spies.error.mock.calls[0]?.[0]).toBe(m.tunnel_saved_not_restarted({ name: 'NL', reason: 'нет маршрута до eth3' })));
		expect(spies.success).not.toHaveBeenCalled();
	});
});
