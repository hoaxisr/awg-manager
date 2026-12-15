import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import type { TunnelReferencedError } from '$lib/types';
import type { WarpMasqueTunnelStatus } from '$lib/types/warpscout';

const api = vi.hoisted(() => ({
	warpscoutMasqueStart: vi.fn(),
	warpscoutMasqueStop: vi.fn(),
	warpscoutMasqueDelete: vi.fn(),
	warpscoutMasqueDefaultRoute: vi.fn(),
	warpscoutMasqueProbe: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/stores/singboxRouter', () => ({
	singboxRouter: {
		settings: { subscribe: (fn: (v: null) => void) => { fn(null); return () => {}; } },
		reloadSettings: vi.fn(async () => {}),
	},
}));

import WarpMasqueTunnelsCard from './WarpMasqueTunnelsCard.svelte';
import { notifications } from '$lib/stores/notifications';

const base: WarpMasqueTunnelStatus = {
	id: 'masque-1',
	name: 'WARP MASQUE DME',
	enabled: true,
	running: true,
	defaultRoute: true,
	opkgIndex: 10,
	iface: 'opkgtun10',
	ndmsName: 'OpkgTun10',
	addressV4: '172.16.0.3',
	endpoint: '162.159.198.2:443',
	masque: { transport: 'http3', sni: 'consumer-masque.cloudflareclient.com', port: 443 },
	warpPlus: false,
	createdAt: '2026-12-15T10:00:00Z',
};

describe('WarpMasqueTunnelsCard', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
	});

	it('toggles defaultRoute via API and notifies parent', async () => {
		const onchanged = vi.fn().mockResolvedValue(undefined);
		api.warpscoutMasqueDefaultRoute.mockResolvedValueOnce({ ...base, defaultRoute: false });

		render(WarpMasqueTunnelsCard, { props: { tunnels: [base], onchanged } });

		const toggle = screen.getByRole('checkbox', { name: /политиках доступа/i });
		expect(toggle).toHaveProperty('checked', true);

		await fireEvent.click(toggle);

		await waitFor(() => {
			expect(api.warpscoutMasqueDefaultRoute).toHaveBeenCalledWith('masque-1', false);
			expect(onchanged).toHaveBeenCalledTimes(1);
		});
	});

	it('hides start/stop and defaultRoute toggle for unreadable tunnel while keeping delete', () => {
		render(WarpMasqueTunnelsCard, {
			props: {
				tunnels: [{ ...base, enabled: false, running: false, unreadable: true }],
				onchanged: vi.fn(),
			},
		});

		expect(screen.getByText('Ключ недоступен')).toBeTruthy();
		expect(screen.queryByRole('checkbox')).toBeNull();
		expect(screen.queryByRole('button', { name: /Запустить|Остановить/i })).toBeNull();
		expect(screen.getByRole('button', { name: 'Удалить' })).toBeTruthy();
	});

	it('opens TunnelReferencedModal when delete fails with 409 tunnel_referenced', async () => {
		const refErr = Object.assign(new Error('tunnel_referenced'), {
			details: {
				routerOther: ['cascade:Proton NL', 'dns_route:YouTube'],
			} as TunnelReferencedError,
		});
		api.warpscoutMasqueDelete.mockRejectedValueOnce(refErr);

		render(WarpMasqueTunnelsCard, { props: { tunnels: [base], onchanged: vi.fn() } });

		await fireEvent.click(screen.getByRole('button', { name: 'Удалить' }));
		const confirmBtns = await screen.findAllByRole('button', { name: 'Удалить' });
		await fireEvent.click(confirmBtns.at(-1)!);

		await waitFor(() => {
			expect(api.warpscoutMasqueDelete).toHaveBeenCalledWith('masque-1');
			expect(screen.getByText(/Proton NL/)).toBeTruthy();
			expect(screen.getByText(/YouTube/)).toBeTruthy();
		});
	});
});
