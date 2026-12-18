import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ start: vi.fn().mockResolvedValue(undefined), stop: vi.fn().mockResolvedValue(undefined) }));
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const state = writable({ data: null as unknown, loading: false, error: null });
	return { tunnels: { subscribe: state.subscribe, set: state.set, start: h.start, stop: h.stop } };
});
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn() } }));

vi.mock('$lib/stores/traffic', () => ({
	getTrafficRates: (id: string) => (id === 't1' ? { rx: [125000, 100], tx: [12500, 10] } : { rx: [], tx: [] }),
	getCurrentTrafficRate: (id: string) => (id === 't1' ? { rx: 125000, tx: 12500 } : { rx: 0, tx: 0 }),
	loadHistory: vi.fn(),
	subscribeTraffic: () => () => {},
}));

import { tunnels } from '$lib/stores/tunnels';
import TunnelsCard from './TunnelsCard.svelte';

const item = (over: Record<string, unknown>) => ({ id: 't1', name: 'WARP', type: 'awg', backend: 'nativewg', status: 'running', enabled: true, endpoint: '', address: '', pingCheck: { status: 'disabled', restartCount: 0, failCount: 0, failThreshold: 3 }, ...over });
const setList = (list: unknown[]) =>
	(tunnels as unknown as { set: (v: unknown) => void }).set({ data: { tunnels: list, external: [], system: [] }, loading: false, error: null });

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

	it('running со startedAt — «подключён» и длительность; имя ведёт на туннель', () => {
		const startedAt = new Date(Date.now() - (3 * 86400 + 4 * 3600) * 1000).toISOString();
		setList([item({ startedAt })]);
		render(TunnelsCard);
		expect(screen.getByText(/подключён/)).toBeTruthy();
		expect(screen.getByText(/3 д/)).toBeTruthy();
		expect(screen.getByRole('link', { name: 'WARP' }).getAttribute('href')).toBe('/tunnels/t1');
	});

	it('плашка: «подключён чч:мм:сс» зелёная, у выключенного серая; справа ↓/↑', () => {
		const startedAt = new Date(Date.now() - (3600 + 120 + 5) * 1000).toISOString();
		setList([item({ startedAt }), item({ id: 't2', name: 'OFF', status: 'stopped', enabled: false })]);
		render(TunnelsCard);
		const on = screen.getByText(/^подключён 01:02:0\d$/);
		expect(on.closest('.badge')!.classList.contains('state-ok')).toBe(true);
		const off = screen.getByText('выключен');
		expect(off.closest('.badge')!.classList.contains('state-off')).toBe(true);
		expect(screen.getByText(/↓ 1 Мбит\/с/)).toBeTruthy();
		expect(screen.getByText(/↑ 100 Кбит\/с/)).toBeTruthy();
		expect(screen.getAllByText(/↓/).length).toBe(1);
	});

	it('startedAt не разбирается — просто «подключён», без NaN', () => {
		setList([item({ startedAt: 'не дата' })]);
		render(TunnelsCard);
		expect(screen.getByText('подключён')).toBeTruthy();
		expect(screen.queryByText(/NaN/)).toBeNull();
	});

	it('ссылка «Все туннели» ведёт на /tunnels', () => {
		setList([item({})]);
		render(TunnelsCard);
		expect(screen.getByRole('link', { name: 'Все туннели' }).getAttribute('href')).toBe('/tunnels');
	});

	it('broken — «нет рукопожатия»', () => {
		setList([item({ status: 'broken' })]);
		render(TunnelsCard);
		expect(screen.getByText(/нет рукопожатия/)).toBeTruthy();
	});

	it('пустой список — «Туннелей нет» и кнопки добавления', () => {
		setList([]);
		render(TunnelsCard);
		expect(screen.getByText('Туннелей нет')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Добавить туннель' }).getAttribute('href')).toBe('/tunnels/new');
		expect(screen.getByRole('button', { name: 'Импорт из файла' }).getAttribute('href')).toBe('/tunnels?import=file');
	});
});
