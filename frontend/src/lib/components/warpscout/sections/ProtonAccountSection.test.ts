import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';
import type { ProtonAccount, WarpScoutState, WarpTunnelRef } from '$lib/types/warpscout';

const api = vi.hoisted(() => ({
	warpscoutState: vi.fn(),
	warpscoutTargets: vi.fn(),
	warpscoutSaveConfig: vi.fn(),
	protonConnect: vi.fn(),
	protonImport: vi.fn(),
	protonRefresh: vi.fn(),
	protonPing: vi.fn(),
	protonDelete: vi.fn(),
	warpscoutApply: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import { createFreeVpnState, type FreeVpnState } from '../freeVpnState.svelte';
import ProtonAccountSection from './ProtonAccountSection.svelte';
import ProtonServersSection from './ProtonServersSection.svelte';

const KEY = 'AbCdEfGhIjKlMnOpQrStUvWxYz0123456789=';

function proton(over: Partial<ProtonAccount> = {}): ProtonAccount {
	return {
		source: 'free',
		publicKey: KEY,
		certExpires: '2026-12-30T10:00:00Z',
		servers: [
			{ name: 'NL-FREE#1', country: 'NL', endpoint: '203.0.113.10:51820', publicKey: 'k' },
			{ name: 'JP-FREE#2', country: 'JP', endpoint: '203.0.113.20:51820', publicKey: 'k' },
		],
		...over,
	};
}

function scoutState(over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: null,
		accountUnreadable: false,
		defaultWan: 'ppp0',
		routes: [
			{ name: 'ppp0', label: 'Provider', kind: 'wan', up: true },
			{ name: 'nwg1', label: 'WARP HEL', kind: 'warp', up: true },
		],
		config: {
			profileMode: 'single',
			profiles: [],
			awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
		},
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history: [],
		usedIpv4: [],
		proton: proton(),
		...over,
	};
}

const protonTunnel: WarpTunnelRef = {
	mode: 'native',
	id: 'pv1',
	name: 'ProtonVPN',
	iface: 'nwg5',
	endpoint: '203.0.113.10:51820',
	isWarp: false,
	isProton: true,
	running: true,
	protected: false,
};

function mount(over: Partial<WarpScoutState> = {}, targets: WarpTunnelRef[] = []): FreeVpnState {
	const st = createFreeVpnState();
	const s = scoutState(over);
	st.ws = s;
	st.targets = targets;
	api.warpscoutState.mockResolvedValue(s);
	render(ProtonAccountSection, { st });
	return st;
}

const btn = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });

describe('ProtonAccountSection', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
	});
	afterEach(cleanup);

	it('shows source, short key, certificate date and server count as rows', () => {
		mount();
		expect(screen.getByText(m.proton_source_free())).toBeTruthy();
		const key = screen.getByTitle(KEY);
		expect(key.textContent).toBe(`${KEY.slice(0, 10)}…`);
		expect(screen.getByText(m.freevpn_proton_row_cert())).toBeTruthy();
		expect(screen.getByText(m.freevpn_proton_row_servers())).toBeTruthy();
		expect(screen.getByText('2')).toBeTruthy();
	});

	it('custom configs have no certificate row and no refresh link', () => {
		mount({ proton: proton({ source: 'custom', certExpires: undefined }) });
		expect(screen.getByText(m.proton_source_custom())).toBeTruthy();
		expect(screen.queryByText(m.freevpn_proton_row_cert())).toBeNull();
		expect(screen.queryByRole('button', { name: m.freevpn_proton_refresh_link() })).toBeNull();
	});

	it('shows the unreadable warning', () => {
		mount({ protonUnreadable: true });
		expect(screen.getByText(m.proton_unreadable())).toBeTruthy();
	});

	it('refresh and ping run their API calls and reload the state', async () => {
		api.protonRefresh.mockResolvedValue(undefined);
		api.protonPing.mockResolvedValue(undefined);
		mount();
		await fireEvent.click(btn(m.freevpn_proton_refresh_link()));
		await waitFor(() => expect(api.protonRefresh).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(api.warpscoutState).toHaveBeenCalled());
		await fireEvent.click(btn(m.freevpn_proton_ping_link()));
		await waitFor(() => expect(api.protonPing).toHaveBeenCalledTimes(1));
		expect(get(notifications).some((n) => n.message === m.proton_pinged())).toBe(true);
	});

	it('shares one lock with the servers section: no request starts while another runs', async () => {
		let finishPing!: () => void;
		api.protonPing.mockReturnValue(new Promise<void>((r) => (finishPing = r)));
		api.warpscoutTargets.mockResolvedValue([]);
		const st = mount();
		render(ProtonServersSection, { st });
		const create = () => screen.getAllByRole<HTMLButtonElement>('button', { name: m.proton_create() });

		await fireEvent.click(btn(m.freevpn_proton_ping_link()));
		await waitFor(() => expect(create().every((b) => b.disabled)).toBe(true));
		finishPing();
		await waitFor(() => expect(create().every((b) => !b.disabled)).toBe(true));

		let finishApply!: () => void;
		api.warpscoutApply.mockReturnValue(new Promise<void>((r) => (finishApply = r)));
		await fireEvent.click(create()[0]);
		await waitFor(() => expect(btn(m.freevpn_proton_ping_link()).disabled).toBe(true));
		expect(btn(m.freevpn_proton_refresh_link()).disabled).toBe(true);
		expect(btn(m.freevpn_proton_replace_link()).disabled).toBe(true);
		expect(btn(m.common_delete()).disabled).toBe(true);
		finishApply();
		await waitFor(() => expect(btn(m.freevpn_proton_ping_link()).disabled).toBe(false));
	});

	it('blocks delete while a Proton tunnel exists', () => {
		mount({}, [protonTunnel]);
		expect(btn(m.common_delete()).disabled).toBe(true);
	});

	it('deletes after confirmation when there is no Proton tunnel', async () => {
		api.protonDelete.mockResolvedValue(undefined);
		mount();
		await fireEvent.click(btn(m.common_delete()));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole<HTMLButtonElement>('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.protonDelete).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('closes the confirmation and reports the error when delete fails', async () => {
		api.protonDelete.mockRejectedValue(new Error('boom'));
		mount();
		await fireEvent.click(btn(m.common_delete()));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole<HTMLButtonElement>('button', { name: m.common_delete() }));
		await waitFor(() => expect(get(notifications).some((n) => n.type === 'error')).toBe(true));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('route row shows the scanner route and «изменить» opens the route choice in the section', async () => {
		mount();
		expect(screen.getByText(m.warpscout_route_auto_named({ name: 'Provider' }))).toBeTruthy();
		expect(document.querySelector('.route-field')).toBeNull();
		await fireEvent.click(btn(m.freevpn_proton_route_change()));
		expect(document.querySelector('.route-field')).not.toBeNull();
		expect(screen.getByText(m.freevpn_route_label())).toBeTruthy();
	});

	it('replace opens the two-path plate, «Отмена» closes it', async () => {
		mount();
		expect(screen.getByText(m.proton_route_note({ route: m.warpscout_route_auto_named({ name: 'Provider' }) }))).toBeTruthy();
		expect(screen.queryByText(m.proton_free_title())).toBeNull();
		await fireEvent.click(btn(m.freevpn_proton_replace_link()));
		expect(screen.getByText(m.proton_free_title())).toBeTruthy();
		expect(screen.getByText(m.proton_custom_title())).toBeTruthy();
		expect(screen.getByText(m.freevpn_proton_row_route())).toBeTruthy();
		expect(screen.getByText(m.proton_route_note({ route: m.warpscout_route_auto_named({ name: 'Provider' }) }))).toBeTruthy();
		await fireEvent.click(btn(m.freevpn_proton_replace_cancel()));
		expect(screen.queryByText(m.proton_free_title())).toBeNull();
	});

	describe('without an account', () => {
		it('shows the plate with both paths and no rows', () => {
			mount({ proton: undefined });
			expect(screen.getByText(m.proton_free_title())).toBeTruthy();
			expect(screen.getByText(m.proton_custom_title())).toBeTruthy();
			expect(screen.queryByText(m.freevpn_proton_row_source())).toBeNull();
		});

		it('shows the route row and the Russian-WAN warning above the plate', async () => {
			mount({ proton: undefined });
			expect(screen.getByText(m.freevpn_proton_row_route())).toBeTruthy();
			expect(screen.getByText(m.warpscout_route_auto_named({ name: 'Provider' }))).toBeTruthy();
			expect(screen.getByText(m.proton_route_note({ route: m.warpscout_route_auto_named({ name: 'Provider' }) }))).toBeTruthy();
			expect(document.querySelector('.route-field')).toBeNull();
			await fireEvent.click(btn(m.freevpn_proton_route_change()));
			expect(document.querySelector('.route-field')).not.toBeNull();
		});

		it('«Согласен» enables «Подключить», which connects and reloads', async () => {
			api.protonConnect.mockResolvedValue(undefined);
			mount({ proton: undefined });
			const connect = btn(m.proton_free_connect());
			expect(connect.disabled).toBe(true);
			await fireEvent.click(screen.getByRole('checkbox'));
			expect(connect.disabled).toBe(false);
			await fireEvent.click(connect);
			await waitFor(() => expect(api.protonConnect).toHaveBeenCalledWith(true));
			await waitFor(() => expect(api.warpscoutState).toHaveBeenCalled());
			expect(get(notifications).some((n) => n.message === m.proton_connected())).toBe(true);
		});

		it('«Импортировать (N)» imports the pasted configs', async () => {
			api.protonImport.mockResolvedValue(undefined);
			mount({ proton: undefined });
			const area = screen.getByRole<HTMLTextAreaElement>('textbox');
			await fireEvent.input(area, { target: { value: '[Interface]\nPrivateKey = a\n\n[Interface]\nPrivateKey = b\n' } });
			await fireEvent.click(btn(m.proton_custom_import({ count: 2 })));
			await waitFor(() => expect(api.protonImport).toHaveBeenCalledTimes(1));
			expect(api.protonImport.mock.calls[0][0]).toHaveLength(2);
		});

		it('reports a failed connect and keeps the plate', async () => {
			api.protonConnect.mockRejectedValue(new Error('boom'));
			mount({ proton: undefined });
			await fireEvent.click(screen.getByRole('checkbox'));
			await fireEvent.click(btn(m.proton_free_connect()));
			await waitFor(() => expect(get(notifications).some((n) => n.type === 'error')).toBe(true));
			expect(screen.getByText(m.proton_free_title())).toBeTruthy();
		});
	});
});
