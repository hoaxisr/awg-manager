// График карточки: только этот туннель, период по кнопке, отказ с «Повторить».
import { beforeEach, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const get = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/system', () => ({ getTraffic: get }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import TunnelTraffic from './TunnelTraffic.svelte';

const MBIT = 125_000;
const one = (rate: number) => ({ rx: [rate * 10], tx: [0], rxTotal: 0, txTotal: 0 });

beforeEach(() => vi.resetAllMocks());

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
