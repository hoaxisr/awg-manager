import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { notifications } from '$lib/stores/notifications';
import type { ProtonState, WarpRouteRef, WarpTunnelRef } from '$lib/types/warpscout';

vi.hoisted(() => {
	Object.defineProperty(globalThis, 'ResizeObserver', {
		writable: true,
		configurable: true,
		value: class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	});
});

const api = vi.hoisted(() => ({
	warpscoutProtonConnect: vi.fn(),
	warpscoutProtonServers: vi.fn(),
	warpscoutProtonPing: vi.fn(),
	warpscoutProtonReissue: vi.fn(),
	warpscoutProtonDelete: vi.fn(),
	warpscoutProtonApply: vi.fn(),
	warpscoutProtonExport: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import ProtonScoutCard from './ProtonScoutCard.svelte';

function connectedState(): ProtonState {
	return {
		account: {
			id: 'u1',
			publicKey: 'pub1',
			addressV4: '10.2.0.2/32',
			dnsV4: '10.2.0.1',
			certExpiration: '2027-11-29T00:00:00Z',
			sessionCreatedAt: '2026-11-29T09:00:00Z',
		},
		servers: [
			{
				id: 'nl-1',
				name: 'NL-FREE#1',
				exitCountry: 'NL',
				city: 'Amsterdam',
				tier: 0,
				load: 25,
				status: 1,
				entryIp: '185.107.56.10',
				publicKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
			},
			{
				id: 'jp-1',
				name: 'JP-FREE#2',
				exitCountry: 'JP',
				city: 'Tokyo',
				tier: 0,
				load: 68,
				status: 1,
				entryIp: '185.107.56.20',
				publicKey: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=',
			},
			{
				id: 'us-off',
				name: 'US-FREE#9',
				exitCountry: 'US',
				city: 'New York',
				tier: 0,
				load: 99,
				status: 0,
				entryIp: '185.107.56.30',
				publicKey: 'CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=',
			},
		],
		serversUpdatedAt: '2026-11-29T10:00:00Z',
		ports: [51820, 443, 4500],
	};
}

const warpOuter: WarpTunnelRef = {
	mode: 'native',
	id: 'warp0',
	name: 'WARP HEL',
	iface: 'nwg3',
	endpoint: '162.159.192.1:2408',
	addressV4: '172.16.0.2',
	isWarp: true,
	running: true,
	protected: false,
};

const protonExisting: WarpTunnelRef = {
	mode: 'native',
	id: 'proton1',
	name: 'Proton NL',
	iface: 'nwg4',
	endpoint: '185.107.56.10:51820',
	addressV4: '10.2.0.2',
	isWarp: false,
	isProton: true,
	protonServer: 'NL-FREE#1',
	protonCountry: 'NL',
	running: true,
	protected: false,
	viaIface: 'nwg3',
	viaLabel: 'WARP HEL',
};

const routes: WarpRouteRef[] = [
	{ name: 'nwg3', label: 'WARP HEL', kind: 'warp', up: true, tunnelMode: 'native', tunnelId: 'warp0' },
];

describe('ProtonScoutCard', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
	});
	afterEach(cleanup);

	it('connects free ProtonVPN account using active WARP route by default', async () => {
		const onchanged = vi.fn();
		const ontargetschanged = vi.fn();
		api.warpscoutProtonConnect.mockResolvedValue(connectedState());

		render(ProtonScoutCard, {
			props: {
				proton: { servers: [], ports: [51820, 443] },
				targets: [warpOuter],
				routes,
				onchanged,
				ontargetschanged,
			},
		});

		const btn = screen.getByRole('button', { name: 'Подключить ProtonVPN Free' });
		await fireEvent.click(btn);

		await waitFor(() => expect(api.warpscoutProtonConnect).toHaveBeenCalledWith({ ifname: 'nwg3' }));
		expect(onchanged).toHaveBeenCalledTimes(1);
	});

	it('filters servers by country and creates cascade Proton tunnel over WARP', async () => {
		const onchanged = vi.fn();
		const ontargetschanged = vi.fn();
		api.warpscoutProtonApply.mockResolvedValue({
			tunnel: protonExisting,
			profileId: 'p1',
		});

		const { container } = render(ProtonScoutCard, {
			props: {
				proton: connectedState(),
				targets: [warpOuter],
				routes,
				onchanged,
				ontargetschanged,
			},
		});

		expect(container.querySelectorAll('tbody tr')).toHaveLength(2);
		// Offline server (status: 0) is excluded from counts and table
		expect(container.querySelector('.acct-pill')?.textContent).toContain('2 серв.');
		expect(container.querySelector('.country-chip')?.textContent?.trim()).toBe('Все (2)');

		// Filter to JP
		const jpChip = [...container.querySelectorAll<HTMLButtonElement>('.country-chip')].find((b) =>
			b.textContent?.includes('JP'),
		);
		expect(jpChip).toBeDefined();
		await fireEvent.click(jpChip!);
		expect(container.querySelectorAll('tbody tr')).toHaveLength(1);
		expect(container.textContent).toContain('JP-FREE#2');

		// Click Create tunnel on JP-FREE#2
		const createRowBtn = container.querySelector<HTMLButtonElement>('tbody tr button[title="Создать новый туннель с этим сервером"]');
		expect(createRowBtn).not.toBeNull();
		await fireEvent.click(createRowBtn!);

		const dialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});
		expect(dialog.textContent).toContain('JP-FREE#2');

		const submitBtn = [...dialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')].at(-1)!;
		const rttInput = dialog.querySelector<HTMLInputElement>('input[type="number"]')!;
		await fireEvent.input(rttInput, { target: { value: '125.6' } });
		await fireEvent.click(submitBtn);

		await waitFor(() =>
			expect(api.warpscoutProtonApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'create',
					serverId: 'jp-1',
					exitCountry: 'JP',
					mode: 'native',
					protocol: 'awg',
					viaMode: 'native',
					viaId: 'warp0',
					enableAutopilot: true,
					filters: expect.objectContaining({
						maxRttMs: 126,
					}),
				}),
			),
		);
		expect(onchanged).toHaveBeenCalled();
		expect(ontargetschanged).toHaveBeenCalled();
	});

	it('allows swapping an existing Proton tunnel to another server', async () => {
		const onchanged = vi.fn();
		const ontargetschanged = vi.fn();
		api.warpscoutProtonApply.mockResolvedValue({
			tunnel: { ...protonExisting, endpoint: '185.107.56.20:51820' },
		});

		const { container } = render(ProtonScoutCard, {
			props: {
				proton: connectedState(),
				targets: [warpOuter, protonExisting],
				routes,
				onchanged,
				ontargetschanged,
			},
		});

		const swapBtns = container.querySelectorAll<HTMLButtonElement>(
			'tbody tr button[title="Переключить существующий Proton-туннель на этот сервер"]',
		);
		expect(swapBtns).toHaveLength(2);
		await fireEvent.click(swapBtns[1]);

		const dialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});
		expect(dialog.textContent).toContain('JP-FREE#2');

		const submitBtn = [...dialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')].at(-1)!;
		await fireEvent.click(submitBtn);

		await waitFor(() =>
			expect(api.warpscoutProtonApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'swap',
					serverId: 'jp-1',
					mode: 'native',
					targetId: 'proton1',
					protocol: undefined,
					filters: undefined,
				}),
			),
		);
	});

	it('disables swap submit if selected Proton target becomes protected while modal is open', async () => {
		const onchanged = vi.fn();
		const ontargetschanged = vi.fn();
		const protonSecond: WarpTunnelRef = { ...protonExisting, id: 'proton2', name: 'Proton JP' };

		const view = render(ProtonScoutCard, {
			props: {
				proton: connectedState(),
				targets: [warpOuter, protonExisting, protonSecond],
				routes,
				onchanged,
				ontargetschanged,
			},
		});

		const swapBtn = view.container.querySelector<HTMLButtonElement>(
			'tbody tr button[title="Переключить существующий Proton-туннель на этот сервер"]',
		)!;
		await fireEvent.click(swapBtn);

		const dialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});
		const submitBtn = [...dialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')].at(-1)!;
		expect(submitBtn.disabled).toBe(false);

		// Lock the selected proton1 while proton2 stays selectable -> submit must disable
		await view.rerender({
			proton: connectedState(),
			targets: [warpOuter, { ...protonExisting, protected: true, protectReason: 'locked' }, protonSecond],
			routes,
			onchanged,
			ontargetschanged,
		});
		expect(submitBtn.disabled).toBe(true);
		expect(dialog.textContent).toContain('больше недоступен для подмены');
	});

	it('hides zero Go timestamps instead of rendering placeholder dashes', () => {
		const zeroState = connectedState();
		zeroState.account!.certExpiration = '0001-01-01T00:00:00Z';
		zeroState.serversUpdatedAt = '0001-01-01T00:00:00Z';
		zeroState.pingAt = '0001-01-01T00:00:00Z';
		zeroState.pingIface = 'opkgtun11';

		const { container } = render(ProtonScoutCard, {
			props: {
				proton: zeroState,
				targets: [warpOuter],
				routes,
				onchanged: vi.fn(),
				ontargetschanged: vi.fn(),
			},
		});

		const strip = container.querySelector('.acct-strip')?.textContent ?? '';
		expect(strip).not.toContain('сертификат до');
		expect(strip).not.toContain('обновлено');
		expect(strip).not.toContain('пинг');
	});

	it('displays server pings, sorts country chips by lowest ping, and calls warpscoutProtonPing', async () => {
		const onchanged = vi.fn();
		const state = connectedState();
		state.servers = [
			{
				id: 'no-1',
				name: 'NO-FREE#1',
				exitCountry: 'NO',
				city: 'Oslo',
				tier: 0,
				load: 80,
				pingMs: 63,
				status: 1,
				entryIp: '185.107.56.11',
				publicKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
			},
			{
				id: 'nl-1',
				name: 'NL-FREE#57',
				exitCountry: 'NL',
				city: 'Amsterdam',
				tier: 0,
				load: 72,
				pingMs: 78,
				status: 1,
				entryIp: '185.107.56.22',
				publicKey: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=',
			},
			{
				id: 'jp-1',
				name: 'JP-FREE#2',
				exitCountry: 'JP',
				city: 'Tokyo',
				tier: 0,
				load: 30,
				pingMs: 302,
				status: 1,
				entryIp: '185.107.56.33',
				publicKey: 'CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=',
			},
		];
		state.pingIface = 'nwg3';
		state.pingAt = '2026-11-29T10:05:00Z';
		api.warpscoutProtonPing.mockResolvedValue(state);

		const { container } = render(ProtonScoutCard, {
			props: {
				proton: state,
				targets: [warpOuter],
				routes,
				onchanged,
				ontargetschanged: vi.fn(),
			},
		});

		const strip = container.querySelector('.acct-strip')?.textContent ?? '';
		expect(strip).toContain('пинг');
		expect(strip).toContain('nwg3');

		// Country chips after "Все" must be ordered by lowest ping: NO (63) -> NL (78) -> JP (302)
		const chips = [...container.querySelectorAll<HTMLButtonElement>('.country-chip')].slice(1);
		expect(chips.map((c) => c.textContent?.replace(/\s+/g, ' ').trim())).toEqual([
			expect.stringContaining('NO 1 63 мс'),
			expect.stringContaining('NL 1 78 мс'),
			expect.stringContaining('JP 1 302 мс'),
		]);

		expect(container.querySelector('tbody')?.textContent).toContain('63 мс');

		const pingBtn = screen.getByRole('button', { name: 'Пинг' });
		await fireEvent.click(pingBtn);

		await waitFor(() => expect(api.warpscoutProtonPing).toHaveBeenCalledWith({ ifname: 'nwg3' }));
		expect(onchanged).toHaveBeenCalledTimes(1);
	});

	it('respects autopilotLocked and blocks create when selected outer WARP disappears', async () => {
		const onchanged = vi.fn();
		const ontargetschanged = vi.fn();
		api.warpscoutProtonApply.mockResolvedValue({ tunnel: protonExisting });

		const view = render(ProtonScoutCard, {
			props: {
				proton: connectedState(),
				targets: [warpOuter],
				routes,
				autopilotLocked: true,
				onchanged,
				ontargetschanged,
			},
		});

		const createRowBtn = view.container.querySelector<HTMLButtonElement>(
			'tbody tr button[title="Создать новый туннель с этим сервером"]',
		);
		expect(createRowBtn).not.toBeNull();
		await fireEvent.click(createRowBtn!);

		const dialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});

		const autoCheckbox = dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
		expect(autoCheckbox.disabled).toBe(true);
		expect(autoCheckbox.checked).toBe(false);

		// Simulate outer WARP disappearing while modal is open -> viaLost disables submit
		await view.rerender({
			proton: connectedState(),
			targets: [],
			routes: [],
			autopilotLocked: true,
			onchanged,
			ontargetschanged,
		});
		const submitBtn = [...dialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')].at(-1)!;
		expect(submitBtn.disabled).toBe(true);
		expect(dialog.textContent).toContain('больше недоступен');

		// Restore outer WARP and submit: enableAutopilot must remain false when locked
		await view.rerender({
			proton: connectedState(),
			targets: [warpOuter],
			routes,
			autopilotLocked: true,
			onchanged,
			ontargetschanged,
		});
		expect(submitBtn.disabled).toBe(false);
		await fireEvent.click(submitBtn);
		await waitFor(() =>
			expect(api.warpscoutProtonApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'create',
					enableAutopilot: false,
				}),
			),
		);
	});
});
