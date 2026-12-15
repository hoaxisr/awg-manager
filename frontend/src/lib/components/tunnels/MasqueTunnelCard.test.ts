import { describe, it, expect, vi, beforeEach } from 'vitest';
import { tick } from 'svelte';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';
import MasqueTunnelCard from './MasqueTunnelCard.svelte';
import { api } from '$lib/api/client';
import { tunnels } from '$lib/stores/tunnels';
import type { MasqueDashboardTunnel } from '$lib/types';
import type { WarpMasqueProbeResult } from '$lib/types/warpscout';

vi.mock('$lib/api/client', () => ({
	api: {
		getTraffic: vi.fn().mockResolvedValue({ points: [] }),
		warpscoutMasqueProbe: vi.fn(),
		getIPCheckServices: vi.fn().mockResolvedValue([]),
		getSpeedTestInfo: vi.fn().mockResolvedValue({ available: false, servers: [] }),
	},
}));

const base: MasqueDashboardTunnel = {
	id: 'masque-3b602ff0',
	name: 'WARP MASQUE DME',
	enabled: true,
	running: true,
	opkgIndex: 10,
	iface: 'opkgtun10',
	ndmsName: 'OpkgTun10',
	addressV4: '172.16.0.3',
	endpoint: '162.159.198.2:443',
	masque: {
		transport: 'http3',
		sni: 'consumer-masque.cloudflareclient.com',
		port: 443,
	},
	warpPlus: true,
	createdAt: '2026-12-02T10:00:00Z',
	startedAt: '2026-12-02T10:01:00Z',
	rxBytes: 1024,
	txBytes: 512,
};

describe('MasqueTunnelCard', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		tunnels.clearMasqueProbe(base.id);
	});

	it('renders MASQUE badges, interface, SNI, and traffic across views', () => {
		for (const view of ['cards', 'compact', 'list'] as const) {
			const { unmount } = render(MasqueTunnelCard, {
				props: { tunnel: base, view },
			});
			expect(screen.getByText('WARP MASQUE DME')).toBeTruthy();
			expect(screen.getByText('MASQUE')).toBeTruthy();
			expect(screen.getByText('HTTP/3')).toBeTruthy();
			expect(screen.getByText('WARP+')).toBeTruthy();
			expect(screen.getByText('opkgtun10')).toBeTruthy();
			if (view !== 'list') {
				expect(screen.getByText(/consumer-masque\.cloudflareclient\.com/)).toBeTruthy();
			}
			unmount();
		}
	});

	it('triggers toggle and delete callbacks', async () => {
		const onToggleOnOff = vi.fn();
		const ondelete = vi.fn();
		render(MasqueTunnelCard, {
			props: { tunnel: base, view: 'compact', onToggleOnOff, ondelete },
		});

		const toggle = screen.getByRole('checkbox');
		await fireEvent.click(toggle);
		expect(onToggleOnOff).toHaveBeenCalledTimes(1);
		expect(toggle).toHaveProperty('checked', true);

		const delBtn = screen.getByRole('button', { name: /Удалить туннель «WARP MASQUE DME»/i });
		await fireEvent.click(delBtn);
		expect(ondelete).toHaveBeenCalledTimes(1);
	});

	it('renders lastError with title across cards, compact, and list views', () => {
		const errMsg = 'usque handshake timeout';
		for (const view of ['cards', 'compact', 'list'] as const) {
			const { unmount } = render(MasqueTunnelCard, {
				props: { tunnel: { ...base, running: false, lastError: errMsg }, view },
			});
			const errEl = screen.getByText(errMsg);
			expect(errEl.getAttribute('title')).toBe(errMsg);
			unmount();
		}
	});

	it('probes live connectivity on click and shows latency with trace tooltip', async () => {
		const probeSpy = vi.mocked(api.warpscoutMasqueProbe).mockResolvedValueOnce({
			ok: true,
			latencyMs: 24,
			colo: 'DME',
			loc: 'RU',
			warp: 'on',
			ip: '104.28.214.125',
		});
		const { container } = render(MasqueTunnelCard, {
			props: { tunnel: base, view: 'cards' },
		});

		const pingBtn = container.querySelector('.ping-btn') as HTMLButtonElement;
		expect(pingBtn).toBeTruthy();
		await fireEvent.click(pingBtn);

		expect(probeSpy).toHaveBeenCalledWith(base.id);
		await waitFor(() => {
			expect(pingBtn.textContent).toContain('24ms');
			expect(pingBtn.getAttribute('title')).toBe('DME · RU · warp=on · 104.28.214.125');
		});
	});

	it('shows Нет связи with error tooltip when probe fails and hides button when stopped', async () => {
		vi.mocked(api.warpscoutMasqueProbe).mockResolvedValueOnce({
			ok: false,
			error: 'trace timeout',
		});
		const { container, unmount } = render(MasqueTunnelCard, {
			props: { tunnel: base, view: 'compact' },
		});

		const pingBtn = container.querySelector('.ping-btn') as HTMLButtonElement;
		await fireEvent.click(pingBtn);

		await waitFor(() => {
			expect(pingBtn.textContent).toContain('Нет связи');
			expect(pingBtn.getAttribute('title')).toBe('trace timeout');
		});
		unmount();

		const stopped = render(MasqueTunnelCard, {
			props: { tunnel: { ...base, running: false, enabled: false }, view: 'cards' },
		});
		expect(stopped.container.querySelector('.ping-btn')).toBeNull();
	});

	it('auto-probes running tunnel when autoConnectivityNonce bumps', async () => {
		const probeSpy = vi.mocked(api.warpscoutMasqueProbe).mockResolvedValueOnce({
			ok: true,
			latencyMs: 31,
			colo: 'HEL',
			loc: 'FI',
			warp: 'plus',
		});
		const { container } = render(MasqueTunnelCard, {
			props: { tunnel: base, view: 'list', autoConnectivityNonce: 1, autoConnectivityDelayMs: 0 },
		});

		await waitFor(() => {
			expect(probeSpy).toHaveBeenCalledWith(base.id);
			const pingBtn = container.querySelector('.ping-btn');
			expect(pingBtn?.textContent).toContain('31ms');
		});
	});

	it('allows immediate re-probe after clearMasqueProbe while earlier probe is pending and ignores stale resolution', async () => {
		let resolveFirst!: (val: WarpMasqueProbeResult) => void;
		const firstPromise = new Promise<WarpMasqueProbeResult>((resolve) => {
			resolveFirst = resolve;
		});
		const probeSpy = vi
			.mocked(api.warpscoutMasqueProbe)
			.mockReturnValueOnce(firstPromise)
			.mockResolvedValueOnce({
				ok: true,
				latencyMs: 19,
				colo: 'FRA',
				loc: 'DE',
				warp: 'on',
			});

		const firstCall = tunnels.probeMasque(base.id);
		expect(probeSpy).toHaveBeenCalledTimes(1);

		tunnels.clearMasqueProbe(base.id);
		await tunnels.probeMasque(base.id);
		expect(probeSpy).toHaveBeenCalledTimes(2);
		expect(get(tunnels.masqueProbeMap).get(base.id)).toMatchObject({
			state: 'connected',
			latencyMs: 19,
			colo: 'FRA',
		});

		resolveFirst({ ok: false, error: 'stale failure' });
		await firstCall;

		expect(get(tunnels.masqueProbeMap).get(base.id)).toMatchObject({
			state: 'connected',
			latencyMs: 19,
			colo: 'FRA',
		});
	});

	it('does not cancel pending staggered auto-probe when tunnel object updates on traffic', async () => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		try {
			const probeSpy = vi.mocked(api.warpscoutMasqueProbe).mockResolvedValueOnce({
				ok: true,
				latencyMs: 22,
				colo: 'DME',
				loc: 'RU',
				warp: 'on',
			});
			const { rerender, unmount } = render(MasqueTunnelCard, {
				props: { tunnel: base, view: 'cards', autoConnectivityNonce: 1, autoConnectivityDelayMs: 360 },
			});
			await tick();

			await vi.advanceTimersByTimeAsync(150);
			await rerender({
				tunnel: { ...base, rxBytes: 4096, txBytes: 2048 },
				view: 'cards',
				autoConnectivityNonce: 1,
				autoConnectivityDelayMs: 540,
			});
			await tick();
			await vi.advanceTimersByTimeAsync(250);

			expect(probeSpy).toHaveBeenCalledTimes(1);
			expect(probeSpy).toHaveBeenCalledWith(base.id);
			unmount();
		} finally {
			vi.useRealTimers();
		}
	});

	it('opens diagnostics modal when clicking the Test footer action', async () => {
		const { container } = render(MasqueTunnelCard, {
			props: { tunnel: base, view: 'compact' },
		});

		const testBtn = container.querySelector('.tunnel-list-actions__btn--test') as HTMLButtonElement;
		expect(testBtn).toBeTruthy();
		await fireEvent.click(testBtn);

		await waitFor(() => {
			expect(screen.getByText(/MASQUE.*WARP MASQUE DME/)).toBeTruthy();
		});
	});

	it('disables toggle and keeps delete active for unreadable MASQUE tunnels', async () => {
		const ondelete = vi.fn();
		render(MasqueTunnelCard, {
			props: {
				tunnel: { ...base, enabled: false, running: false, unreadable: true },
				view: 'compact',
				ondelete,
			},
		});
		expect(screen.getByText('Ключ недоступен')).toBeTruthy();
		const toggle = screen.getByRole('checkbox');
		expect(toggle).toHaveProperty('disabled', true);
		const delBtn = screen.getByRole('button', { name: /Удалить туннель «WARP MASQUE DME»/i });
		await fireEvent.click(delBtn);
		expect(ondelete).toHaveBeenCalledTimes(1);
	});

	it('shows DefaultRouteBadge when defaultRoute is false', () => {
		const { container } = render(MasqueTunnelCard, {
			props: {
				tunnel: { ...base, defaultRoute: false },
				view: 'compact',
			},
		});
		expect(container.querySelector('[title*="политиках доступа"]')).toBeTruthy();
	});
});
