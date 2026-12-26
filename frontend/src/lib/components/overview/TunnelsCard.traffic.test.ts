// Скорость в карточке «Туннели» — из истории: видна сразу после загрузки, до
// первых живых точек, и это последняя точка, а не максимум за минуту.
import { expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ getTraffic: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { getTraffic: h.getTraffic, checkConnectivity: () => new Promise(() => {}) } }));
vi.mock('$lib/stores/legacyTunnels', async () => {
	const { readable, writable } = await import('svelte/store');
	const t = { id: 't1', name: 'WARP', type: 'awg', backend: 'nativewg', status: 'running', enabled: true, endpoint: '', address: '', pingCheck: { status: 'disabled', restartCount: 0, failCount: 0, failThreshold: 3 } };
	return {
		tunnels: {
			subscribe: readable({ data: { tunnels: [t], external: [], system: [] }, status: 'fresh', error: null }).subscribe,
			connectivityMap: writable(new Map()), unsettled: writable(new Set()), linkGeneration: () => 0, updateConnectivity: vi.fn(), refetch: vi.fn(),
		},
	};
});

import TunnelsCard from './TunnelsCard.svelte';

it('скорость — последняя точка загруженной истории', async () => {
	// Рядом с последней точкой 8 Мбит/с, в самой последней — 1 Мбит/с.
	const points = Array.from({ length: 120 }, (_, t) => ({ t, rx: 1_000_000, tx: 1_000_000 }));
	points.push({ t: 120, rx: 125_000, tx: 12_500 });
	h.getTraffic.mockResolvedValue({ points, stats: {} });

	render(TunnelsCard);
	expect(await screen.findByText(/↓ 1 Мбит\/с/)).toBeTruthy();
	expect(screen.getByText(/↑ 100 Кбит\/с/)).toBeTruthy();
});
