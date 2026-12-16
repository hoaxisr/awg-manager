import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import type { TrafficMonitorData } from '$lib/types';

const h = vi.hoisted(() => ({ get: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { getTrafficMonitor: h.get } }));

import TrafficMonitor from './TrafficMonitor.svelte';

const resp = (tunnels: TrafficMonitorData['tunnels']): TrafficMonitorData => ({ period: '3m', stepSec: 10, now: 110, tunnels });

afterEach(() => vi.clearAllMocks());

describe('TrafficMonitor', () => {
	it('строка списка на каждый туннель; смена периода перечитывает данные', async () => {
		h.get.mockResolvedValue(
			resp([
				{ id: 'a', name: 'WARP', buckets: [{ t: 100, rx: 1000, tx: 10 }] },
				{ id: 'b', name: 'Дом', buckets: [{ t: 100, rx: 0, tx: 0 }] },
			]),
		);
		render(TrafficMonitor);
		expect(await screen.findByText('WARP')).toBeTruthy();
		expect(screen.getByText('Дом')).toBeTruthy();
		expect(h.get).toHaveBeenCalledWith('3m');
		await fireEvent.click(screen.getByRole('button', { name: '3 ч' }));
		expect(h.get).toHaveBeenLastCalledWith('3h');
	});

	it('нет туннелей — «Туннелей нет» и кнопка добавления', async () => {
		h.get.mockResolvedValue(resp([]));
		render(TrafficMonitor);
		expect(await screen.findByText('Туннелей нет')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Добавить туннель' }).getAttribute('href')).toBe('/tunnels/new');
	});
});
