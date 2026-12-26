import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ start: vi.fn().mockResolvedValue(undefined), stop: vi.fn().mockResolvedValue(undefined), refetch: vi.fn() }));
vi.mock('$lib/stores/legacyTunnels', async () => {
	const { writable } = await import('svelte/store');
	const state = writable({ data: null as unknown, status: 'loading', error: null });
	const connectivityMap = writable(new Map());
	return {
		tunnels: {
			subscribe: state.subscribe, set: state.set, start: h.start, stop: h.stop, refetch: h.refetch,
			connectivityMap, unsettled: writable(new Set()), linkGeneration: () => 0, updateConnectivity: vi.fn(),
		},
	};
});
vi.mock('$lib/api/client', () => ({ api: { checkConnectivity: vi.fn(() => new Promise(() => {})) } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn() } }));

vi.mock('$lib/stores/traffic', () => ({
	getTrafficRates: (id: string) => (id === 't1' ? { rx: [125000, 100], tx: [12500, 10] } : { rx: [], tx: [] }),
	getCurrentTrafficRate: (id: string) => (id === 't1' ? { rx: 125000, tx: 12500 } : { rx: 0, tx: 0 }),
	loadHistory: vi.fn(),
	subscribeTraffic: () => () => {},
}));

import { tunnels } from '$lib/stores/legacyTunnels';
import TunnelsCard from './TunnelsCard.svelte';

const item = (over: Record<string, unknown>) => ({ id: 't1', name: 'WARP', type: 'awg', backend: 'nativewg', status: 'running', enabled: true, endpoint: '', address: '', pingCheck: { status: 'disabled', restartCount: 0, failCount: 0, failThreshold: 3 }, ...over });
const store = tunnels as unknown as { set: (v: unknown) => void; connectivityMap: { set: (v: unknown) => void } };
const setList = (list: unknown[]) => store.set({ data: { tunnels: list, external: [], system: [] }, status: 'fresh', error: null });
const setPing = (connected: boolean, latency: number | null) => store.connectivityMap.set(new Map([['t1', { connected, latency }]]));

beforeEach(() => setPing(true, 45));
afterEach(() => vi.clearAllMocks());

describe('TunnelsCard', () => {
	it('needs_start: переключатель выключен, клик запускает туннель', async () => {
		setList([item({ status: 'needs_start' })]);
		render(TunnelsCard);
		const toggle = screen.getByRole('checkbox', { name: 'WARP' });
		expect((toggle as HTMLInputElement).checked).toBe(false);
		await fireEvent.click(toggle);
		expect(h.start).toHaveBeenCalledWith('t1');
		expect(h.stop).not.toHaveBeenCalled();
	});

	it('работает: плашка зелёная, рядом время работы и пинг; имя ведёт на туннель; справа ↓/↑', () => {
		const startedAt = new Date(Date.now() - (3 * 86400 + 4 * 3600) * 1000).toISOString();
		setList([item({ startedAt }), item({ id: 't2', name: 'OFF', status: 'stopped', enabled: false })]);
		render(TunnelsCard);
		expect(screen.getByText('Работает').closest('.badge')!.classList.contains('state-ok')).toBe(true);
		expect(screen.getByText(/3 д/)).toBeTruthy();
		expect(screen.getByRole('button', { name: /^Пинг WARP: 45 мс/ })).toBeTruthy();
		expect(screen.getByRole('link', { name: 'WARP' }).getAttribute('href')).toBe('/tunnels/t1');
		expect(screen.getByText('Выключен').closest('.badge')!.classList.contains('state-off')).toBe(true);
		expect(screen.getByText(/↓ 1 Мбит\/с/)).toBeTruthy();
		expect(screen.getByText(/↑ 100 Кбит\/с/)).toBeTruthy();
		expect(screen.getAllByText(/↓/).length).toBe(1);
	});

	it('startedAt не разбирается — состояние без времени, без NaN', () => {
		setList([item({ startedAt: 'не дата' })]);
		render(TunnelsCard);
		expect(screen.getByText('Работает')).toBeTruthy();
		expect(screen.queryByText(/NaN/)).toBeNull();
	});

	it('проверка не прошла — «Нет связи» с причиной', () => {
		setPing(false, null);
		setList([item({})]);
		render(TunnelsCard);
		expect(screen.getByText('Нет связи').closest('.badge')!.classList.contains('state-err')).toBe(true);
		expect(screen.getByText('проверка через туннель не прошла')).toBeTruthy();
	});

	it('список не загрузился — причина и «Повторить»', async () => {
		store.set({ data: null, status: 'error', error: new Error('tunnels 500') });
		render(TunnelsCard);
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(h.refetch).toHaveBeenCalled();
	});

	it('ссылка «Все туннели» ведёт на /tunnels', () => {
		setList([item({})]);
		render(TunnelsCard);
		expect(screen.getByRole('link', { name: 'Все туннели' }).getAttribute('href')).toBe('/tunnels');
	});

	it('пустой список — «Туннелей нет» и кнопка добавления', () => {
		setList([]);
		render(TunnelsCard);
		expect(screen.getByText('Туннелей нет')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Добавить туннель' }).getAttribute('href')).toBe('/tunnels/new');
	});
});
