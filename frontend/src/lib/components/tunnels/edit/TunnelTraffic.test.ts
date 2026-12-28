// График карточки: только этот туннель, период по кнопке, отказ с «Повторить».
import { beforeEach, expect, it, vi } from 'vitest';
import { stream } from '$lib/test-utils/coreStream';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const get = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/system', () => ({ getTraffic: get }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import TunnelTraffic from './TunnelTraffic.svelte';

const MBIT = 125_000;
const one = (rate: number) => ({ rx: [rate * 10], tx: [0], rxTotal: 0, txTotal: 0 });

beforeEach(() => {
	vi.resetAllMocks();
	localStorage.clear();
});

it('скорость — этого туннеля, а не суммы', async () => {
	get.mockResolvedValue({ step: 10, start: 1000, tunnels: { t1: one(8 * MBIT), t2: one(100 * MBIT) } });
	const { container } = render(TunnelTraffic, { id: 't1' });
	await waitFor(() => expect(container.textContent).toMatch(/\b8[.,]?0* /));
	expect(container.textContent).not.toMatch(/108|100/);
	await fireEvent.click(screen.getByRole('button', { name: /24/ }));
	await waitFor(() => expect(get).toHaveBeenLastCalledWith('24h'));
});

it('отказ — словами и «Повторить»', async () => {
	get.mockRejectedValue(new Error('ядро не ответило'));
	render(TunnelTraffic, { id: 't1' });
	const again = await screen.findByRole('button', { name: 'Повторить' });
	get.mockResolvedValue({ step: 10, start: 1000, tunnels: { t1: one(MBIT) } });
	await fireEvent.click(again);
	await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
});

it('свёрнутый: ни графика, ни чтения истории; выбор помнится и в другом туннеле', async () => {
	get.mockResolvedValue({ step: 10, start: 1000, tunnels: { t1: one(MBIT) } });
	const { container } = render(TunnelTraffic, { id: 't1' });
	const fold = () => screen.getByRole('button', { name: 'Трафик' });
	await waitFor(() => expect(container.querySelector('svg.chart-svg')).toBeTruthy());
	await fireEvent.click(fold());
	expect(fold().getAttribute('aria-expanded')).toBe('false');
	expect(container.querySelector('svg.chart-svg')).toBeNull();
	expect(screen.queryByRole('button', { name: /24/ })).toBeNull();
	expect(stream.get('traffic')?.size).toBe(0);
	expect(localStorage.getItem('awgm-tunnel-traffic-open')).toBe('0');

	cleanup();
	get.mockClear();
	render(TunnelTraffic, { id: 't2' });
	expect(get).not.toHaveBeenCalled();
	await fireEvent.click(fold());
	await waitFor(() => expect(get).toHaveBeenCalledWith('1h'));
});
