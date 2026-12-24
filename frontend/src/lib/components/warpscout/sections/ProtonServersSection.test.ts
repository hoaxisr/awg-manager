import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';
import type { ProtonServer, WarpScoutState, WarpTunnelRef } from '$lib/types/warpscout';
import { expectFieldHelp } from '../fieldHelp.test-helper';

const api = vi.hoisted(() => ({
	warpscoutState: vi.fn(),
	warpscoutTargets: vi.fn(),
	warpscoutApply: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

// Панель Dropdown читает ResizeObserver при открытии; в jsdom его нет.
vi.hoisted(() => {
	Object.defineProperty(globalThis, 'ResizeObserver', {
		writable: true,
		value: class {
			observe(): void {}
			unobserve(): void {}
			disconnect(): void {}
		},
	});
});

import { createFreeVpnState } from '../freeVpnState.svelte';
import ProtonServersSection from './ProtonServersSection.svelte';
import serversSource from './ProtonServersSection.svelte?raw';
import { phoneBlock, phoneGrid, ruleFor } from '$lib/test-utils/cssRules';

const srv = (name: string, endpoint: string, over: Partial<ProtonServer> = {}): ProtonServer => ({
	name,
	country: 'NL',
	endpoint,
	publicKey: 'k',
	...over,
});

const warp: WarpTunnelRef = {
	mode: 'native',
	id: 'w1',
	name: 'WARP',
	iface: 'nwg1',
	endpoint: '',
	isWarp: true,
	running: true,
	protected: false,
};
const protonTunnel: WarpTunnelRef = {
	...warp,
	id: 'pv1',
	name: 'ProtonVPN',
	isWarp: false,
	isProton: true,
	endpoint: '203.0.113.10:51820',
};

function mount(targets: WarpTunnelRef[], servers: ProtonServer[]) {
	const st = createFreeVpnState();
	const s = {
		engine: { path: '', available: true },
		account: null,
		accountUnreadable: false,
		defaultWan: '',
		routes: [],
		config: { profileMode: 'single', profiles: [], awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 } },
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history: [],
		usedIpv4: [],
		proton: { source: 'free', publicKey: 'k', servers },
	} as WarpScoutState;
	st.ws = s;
	st.targets = targets;
	api.warpscoutState.mockResolvedValue(s);
	api.warpscoutTargets.mockResolvedValue(targets);
	return { st, view: render(ProtonServersSection, { st }) };
}

const servers = [
	srv('NL-FREE#1', '203.0.113.10:51820', { city: 'Amsterdam', load: 42, pingMs: 31 }),
	srv('JP-FREE#2', '203.0.113.20:51820'),
];

describe('ProtonServersSection', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
	});
	afterEach(cleanup);

	it('renders servers on the shared kv-table with country, load and ping', () => {
		mount([warp], servers);
		const table = document.querySelector('table.kv-table')!;
		expect(table).not.toBeNull();
		expect(table.querySelectorAll('tbody tr')).toHaveLength(2);
		const first = table.querySelector('tbody tr')!;
		expect(first.textContent).toContain('NL-FREE#1');
		expect(first.textContent).toContain('203.0.113.10:51820');
		expect(first.textContent).toContain('NL · Amsterdam');
		expect(first.textContent).toContain('42%');
		expect(first.textContent).toContain(m.warpscout_ms({ ms: 31 }));
	});

	it('on a phone places every cell in the grid and hides none', () => {
		mount([warp], servers);
		const grid = phoneGrid(serversSource, document.querySelector('tbody tr')!);
		expect(grid.hidden).toEqual([]);
		for (const a of ['srv', 'geo', 'load', 'ping', 'act']) {
			expect(grid.cells.get(a)?.classList.contains(`col-${a}`)).toBe(true);
		}
	});

	it('without a tunnel creates one: native by default with autopilot on', async () => {
		api.warpscoutApply.mockResolvedValue({ tunnel: null, profileId: 'p1' });
		mount([warp], servers);
		await fireEvent.click(screen.getAllByRole('button', { name: m.proton_create() })[1]);
		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenCalledWith(
				expect.objectContaining({ action: 'create', provider: 'proton', endpoint: '203.0.113.20:51820', mode: 'native', enableAutopilot: true }),
			),
		);
		await waitFor(() => expect(get(notifications).some((n) => n.message === m.proton_created())).toBe(true));
		await waitFor(() => expect(api.warpscoutTargets).toHaveBeenCalled());
		expect(get(notifications).some((n) => n.type === 'warning')).toBe(false);
	});

	it('names the reason when the created tunnel did not start', async () => {
		const reason = 'адрес 10.2.0.2/32 пересекается с включённым интерфейсом «Proton» (Wireguard2)';
		api.warpscoutApply.mockResolvedValue({ tunnel: { ...protonTunnel, startError: reason }, profileId: 'p1' });
		mount([warp], servers);
		await fireEvent.click(screen.getAllByRole('button', { name: m.proton_create() })[0]);
		await waitFor(() =>
			expect(
				get(notifications).some(
					(n) => n.type === 'warning' && n.message === m.warpscout_created_not_started({ name: 'ProtonVPN', reason }),
				),
			).toBe(true),
		);
		expect(get(notifications).some((n) => n.type === 'success')).toBe(false);
	});

	it('explains what watching the connection changes and keeps the tunnel kind under «Дополнительно»', () => {
		mount([warp], servers);
		expect(screen.getByLabelText<HTMLInputElement>(m.freevpn_watch_label()).checked).toBe(true);
		expect(screen.getByText(m.freevpn_watch_hint_proton())).toBeTruthy();
		const more = document.querySelector<HTMLDetailsElement>('details.kv-more')!;
		expect(more.open).toBe(false);
		expect(more.contains(screen.getByRole('radiogroup', { name: m.proton_create_mode() }))).toBe(true);
	});

	it('does not create a tunnel until it is known whether one exists', () => {
		const { st } = mount([], servers);
		const create = () => screen.getAllByRole<HTMLButtonElement>('button', { name: m.proton_create() });
		expect(create().every((b) => !b.disabled)).toBe(true);
		st.targetsError = new Error('boom');
		flushSync();
		expect(create().every((b) => b.disabled)).toBe(true);
		expect(screen.getByText(m.proton_servers_unknown())).toBeTruthy();
	});

	it('says that the server list is empty instead of an empty table', () => {
		mount([], []);
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.getByText(m.proton_servers_empty())).toBeTruthy();
	});

	it('hides the WARP route explanation behind «?» and lines the autopilot up with the fields', async () => {
		mount([warp], servers);
		await expectFieldHelp(m.proton_create_via(), m.proton_via_hint());
		const row = screen.getByLabelText<HTMLInputElement>(m.freevpn_watch_label()).closest('.toggle-group');
		expect(row?.querySelector('.toggle-spinner-slot')).toBeNull();
	});

	it('native create through a WARP tunnel sends viaMode and viaId', async () => {
		api.warpscoutApply.mockResolvedValue({ tunnel: null, profileId: 'p1' });
		mount([warp], servers);
		await fireEvent.click(screen.getByLabelText<HTMLButtonElement>(m.proton_create_via()));
		await fireEvent.click(screen.getByRole('option', { name: 'WARP' }));
		await fireEvent.click(screen.getAllByRole('button', { name: m.proton_create() })[1]);
		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenCalledWith({
				action: 'create',
				provider: 'proton',
				endpoint: '203.0.113.20:51820',
				mode: 'native',
				enableAutopilot: true,
				viaMode: 'native',
				viaId: 'w1',
			}),
		);
	});

	it('kernel mode hides the cascade choice', async () => {
		mount([warp], servers);
		expect(screen.getByText(m.proton_create_via())).toBeTruthy();
		await fireEvent.click(screen.getByRole('radio', { name: 'Через модуль ядра' }));
		expect(screen.queryByText(m.proton_create_via())).toBeNull();
	});

	it('with a Proton tunnel shows its note, marks the current server and switches in place', async () => {
		api.warpscoutApply.mockResolvedValue({ tunnel: null, profileId: 'p1' });
		mount([warp, protonTunnel], servers);
		expect(screen.getByText(m.proton_tunnel_exists({ name: 'ProtonVPN', endpoint: '203.0.113.10:51820' }))).toBeTruthy();
		expect(screen.queryByText(m.proton_create_mode())).toBeNull();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: m.proton_current() }).disabled).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: m.proton_switch() }));
		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenCalledWith({
				action: 'swap',
				provider: 'proton',
				endpoint: '203.0.113.20:51820',
				mode: 'native',
				targetId: 'pv1',
				enableAutopilot: false,
			}),
		);
		// Уведомление — после перечитывания состояния.
		await waitFor(() => expect(get(notifications).some((n) => n.message === m.proton_switched())).toBe(true));
	});

	it.each([
		['create', [warp], () => m.proton_create(), () => m.freevpn_fail_create()],
		['switch', [warp, protonTunnel], () => m.proton_switch(), () => m.freevpn_fail_proton_switch()],
	] as [string, WarpTunnelRef[], () => string, () => string][])(
		'reports a failed %s and reads the state and the tunnels again',
		async (_name, targets, button, title) => {
			api.warpscoutApply.mockRejectedValue(new Error('порт занят'));
			const { st } = mount(targets, servers);
			await fireEvent.click(screen.getAllByRole('button', { name: button() })[0]);
			const message = m.failure_action({ action: title(), reason: 'порт занят' });
			await waitFor(() => expect(get(notifications).some((n) => n.type === 'error' && n.message === message)).toBe(true));
			expect(api.warpscoutState).toHaveBeenCalledTimes(1);
			expect(api.warpscoutTargets).toHaveBeenCalledTimes(1);
			// Уведомление уйдёт, а плашка в разделе аккаунта останется.
			expect(st.protonFailed?.title()).toBe(title());
		},
	);

	it('reports a refused switch even if the key changed in the background meanwhile', async () => {
		api.warpscoutApply.mockRejectedValue(new Error('порт занят'));
		const { st } = mount([protonTunnel], servers);
		api.warpscoutState.mockResolvedValue({
			...st.ws!,
			proton: { source: 'free', publicKey: 'new', servers, oldKeys: ['k'] },
			protonMoveError: 'туннель «ProtonVPN» выключен',
		});
		await fireEvent.click(screen.getByRole('button', { name: m.proton_switch() }));
		const message = m.failure_action({ action: m.freevpn_fail_proton_switch(), reason: 'порт занят' });
		await waitFor(() => expect(get(notifications).map((n) => n.message)).toEqual([message]));
		expect(st.protonFailed?.title()).toBe(m.freevpn_fail_proton_switch());
	});

	it('answers a refused switch without a second banner when the account section already shows the reason', async () => {
		const reason = 'туннели переведены на новый ключ ProtonVPN, но запись не сохранена';
		api.warpscoutApply.mockRejectedValue(new Error(reason));
		const { st } = mount([protonTunnel], servers);
		api.warpscoutState.mockResolvedValue({
			...st.ws!,
			proton: { source: 'free', publicKey: 'k', servers, oldKeys: ['old='] },
			protonMoveError: reason,
		});
		await fireEvent.click(screen.getByRole('button', { name: m.proton_switch() }));
		const message = m.failure_action({ action: m.proton_move_waiting(), reason });
		await waitFor(() => expect(get(notifications).map((n) => n.message)).toEqual([message]));
		expect(st.protonFailed).toBeNull();
	});

	it.each([
		['create', [warp], () => m.proton_create()],
		['switch', [warp, protonTunnel], () => m.proton_switch()],
	] as [string, WarpTunnelRef[], () => string][])('with an expired key blocks %s and says why', (_name, targets, button) => {
		const { st } = mount(targets, servers);
		const all = () => screen.getAllByRole<HTMLButtonElement>('button', { name: button() });
		expect(all().every((b) => !b.disabled)).toBe(true);
		expect(screen.queryByText(m.proton_servers_expired())).toBeNull();
		st.ws!.proton = { source: 'free', publicKey: 'k', servers, certExpires: '2026-01-05T10:00:00Z' };
		flushSync();
		expect(all().every((b) => b.disabled)).toBe(true);
		expect(screen.getByText(m.proton_servers_expired())).toBeTruthy();
	});

	it('keeps the route and the watching choice while another tab is open and drops a deleted route', async () => {
		api.warpscoutApply.mockResolvedValue({ tunnel: null });
		const { st } = mount([warp], servers);
		await fireEvent.click(screen.getByLabelText<HTMLButtonElement>(m.proton_create_via()));
		await fireEvent.click(screen.getByRole('option', { name: 'WARP' }));
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.freevpn_watch_label()));
		cleanup();
		render(ProtonServersSection, { st });
		const create = () => screen.getAllByRole('button', { name: m.proton_create() })[0];
		await fireEvent.click(create());
		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenCalledWith(expect.objectContaining({ viaId: 'w1', enableAutopilot: false })),
		);

		await waitFor(() => expect(st.protonBusy).toBe(false));
		st.targets = [];
		flushSync();
		await fireEvent.click(create());
		await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(2));
		expect(api.warpscoutApply.mock.calls[1][0]).not.toHaveProperty('viaId');
	});

	it('on a phone names the load and the ping, whose headers are hidden there', () => {
		mount([warp], servers);
		for (const [cell, label] of [['.col-load', m.proton_col_load()], ['.col-ping', m.proton_col_ping()]]) {
			const el = document.querySelector(`tbody ${cell} .phone-label`);
			expect(el?.textContent).toBe(label);
			expect(ruleFor(phoneBlock(serversSource), '.phone-label', el)).toContain('display: inline');
		}
	});
});
