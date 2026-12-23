import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';
import { noteServerDate } from '$lib/utils/serverClock';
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
		certExpires: '2099-12-30T10:00:00Z',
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
	api.warpscoutTargets.mockResolvedValue(targets);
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

	it('refresh and ping run their API calls, say what was done and reload the state', async () => {
		api.protonRefresh.mockResolvedValue(proton());
		api.protonPing.mockResolvedValue(proton());
		mount();
		await fireEvent.click(btn(m.freevpn_proton_refresh_link()));
		await waitFor(() => expect(api.protonRefresh).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(api.warpscoutState).toHaveBeenCalled());
		await waitFor(() => expect(get(notifications).map((n) => n.message)).toEqual([m.proton_refreshed()]));
		await waitFor(() => expect(btn(m.freevpn_proton_ping_link()).disabled).toBe(false));
		await fireEvent.click(btn(m.freevpn_proton_ping_link()));
		await waitFor(() => expect(api.protonPing).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(get(notifications).some((n) => n.message === m.proton_pinged())).toBe(true));
	});

	it('shares one lock with the servers section: no request starts while another runs', async () => {
		let finishPing!: () => void;
		api.protonPing.mockReturnValue(new Promise<void>((r) => (finishPing = r)));
		const st = mount();
		render(ProtonServersSection, { st });
		const create = () => screen.getAllByRole<HTMLButtonElement>('button', { name: m.proton_create() });

		await fireEvent.click(btn(m.freevpn_proton_ping_link()));
		await waitFor(() => expect(create().every((b) => b.disabled)).toBe(true));
		finishPing();
		await waitFor(() => expect(create().every((b) => !b.disabled)).toBe(true));

		let finishApply!: () => void;
		api.warpscoutApply.mockReturnValue(new Promise((r) => (finishApply = () => r({ tunnel: null, profileId: 'p1' }))));
		await fireEvent.click(create()[0]);
		await waitFor(() => expect(btn(m.freevpn_proton_ping_link()).disabled).toBe(true));
		expect(btn(m.freevpn_proton_refresh_link()).disabled).toBe(true);
		expect(btn(m.freevpn_proton_replace_link()).disabled).toBe(true);
		expect(btn(m.proton_delete_key()).disabled).toBe(true);
		finishApply();
		await waitFor(() => expect(btn(m.freevpn_proton_ping_link()).disabled).toBe(false));
	});

	it('names the tunnel that uses the key and says why the key cannot be deleted', () => {
		mount({}, [protonTunnel]);
		const row = screen.getByTitle(KEY).closest('.kv-row')!;
		expect(row.textContent).toContain(m.proton_key_used());
		expect(row.textContent).toContain('ProtonVPN');
		expect(btn(m.proton_delete_key()).disabled).toBe(true);
		expect(screen.getByText(m.proton_delete_blocked({ name: 'ProtonVPN' }))).toBeTruthy();
	});

	it('says that a free key is free and lets delete it', () => {
		mount();
		expect(screen.getByText(m.proton_key_free())).toBeTruthy();
		expect(btn(m.proton_delete_key()).disabled).toBe(false);
	});

	it('does not call the key free while the tunnel list is not loaded', () => {
		const st = mount();
		st.targetsError = new Error('boom');
		flushSync();
		expect(screen.queryByText(m.proton_key_free())).toBeNull();
		expect(btn(m.proton_delete_key()).disabled).toBe(true);
		expect(screen.getByText(m.proton_delete_unknown())).toBeTruthy();
	});

	describe('changing the key', () => {
		/** Ответ сервера после смены ключа: новое состояние с ключом `publicKey`. */
		const serverKey = (publicKey: string) =>
			api.warpscoutState.mockResolvedValue(scoutState({ proton: proton({ publicKey }) }));
		async function rekey(): Promise<void> {
			await fireEvent.click(btn(m.proton_rekey()));
			const dialog = await screen.findByRole('dialog');
			expect(api.protonConnect).not.toHaveBeenCalled();
			await fireEvent.click(within(dialog).getByRole('button', { name: m.proton_rekey() }));
			await waitFor(() => expect(api.protonConnect).toHaveBeenCalledWith(true));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		}

		it('changes the key after confirmation and reads the state and the tunnels again', async () => {
			api.protonConnect.mockResolvedValue(proton({ publicKey: 'NewKeyNewKeyNewKey=' }));
			mount({}, [protonTunnel]);
			serverKey('NewKeyNewKeyNewKey=');
			await fireEvent.click(btn(m.proton_rekey()));
			const dialog = await screen.findByRole('dialog');
			expect(dialog.textContent).toContain(m.proton_rekey_tunnel({ name: 'ProtonVPN' }));
			await fireEvent.click(within(dialog).getByRole('button', { name: m.proton_rekey() }));
			await waitFor(() => expect(get(notifications).some((n) => n.message === m.proton_rekeyed())).toBe(true));
			expect(screen.getByTitle('NewKeyNewKeyNewKey=')).toBeTruthy();
			expect(api.warpscoutTargets).toHaveBeenCalledTimes(1);
			expect(screen.queryByRole('alert')).toBeNull();
		});

		it('names the reason once, without other advice, and the next action removes the message', async () => {
			api.protonConnect.mockRejectedValue(new Error('Proton отклонил ключ'));
			api.protonPing.mockResolvedValue(proton());
			mount({}, [protonTunnel]);
			await rekey();
			expect(screen.getByRole('alert').textContent?.trim()).toBe(
				m.failure_action({ action: m.proton_fail_rekey(), reason: 'Proton отклонил ключ' }),
			);
			// Отказ мог случиться на полпути — показано то, что есть на сервере.
			expect(api.warpscoutState).toHaveBeenCalled();
			expect(api.warpscoutTargets).toHaveBeenCalled();

			await fireEvent.click(btn(m.freevpn_proton_ping_link()));
			await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		});

		it('shows one message when the key is new and the tunnel still waits for it', async () => {
			const reason = 'туннель «ProtonVPN» занят — перевод на новый ключ продолжится, когда он освободится';
			api.protonConnect.mockRejectedValue(new Error(reason));
			mount({}, [protonTunnel]);
			api.warpscoutState.mockResolvedValue(
				scoutState({ proton: proton({ publicKey: 'NewKeyNewKeyNewKey=', oldKeys: [KEY] }), protonMoveError: reason }),
			);
			await rekey();
			await waitFor(() => expect(screen.getByTitle('NewKeyNewKeyNewKey=')).toBeTruthy());
			expect(screen.getAllByRole('alert').map((a) => a.textContent?.trim())).toEqual([
				m.failure_action({ action: m.proton_move_waiting(), reason }),
			]);
		});

		it('does not call the key unchanged when only the tunnel restart failed', async () => {
			api.protonConnect.mockRejectedValue(new Error('перезапустите туннель «ProtonVPN»'));
			mount({}, [protonTunnel]);
			serverKey('NewKeyNewKeyNewKey=');
			await rekey();
			await waitFor(() =>
				expect(screen.getByRole('alert').textContent?.trim()).toBe(
					m.failure_action({ action: m.proton_key_new_failed(), reason: 'перезапустите туннель «ProtonVPN»' }),
				),
			);
		});

		it('does not blame a failed ping on the key that changed meanwhile', async () => {
			api.protonPing.mockRejectedValue(new Error('нет ответа'));
			mount({}, [protonTunnel]);
			serverKey('NewKeyNewKeyNewKey=');
			await fireEvent.click(btn(m.freevpn_proton_ping_link()));
			await waitFor(() => expect(screen.getByRole('alert').textContent).toContain(m.proton_fail_ping()));
		});

		it.each([
			['the tunnel moved to it', [protonTunnel], () => m.proton_refreshed_rekeyed()],
			['there is no tunnel', [], () => m.proton_refreshed_new_key()],
		] as [string, WarpTunnelRef[], () => string][])(
			'says by the response that refreshing registered a new key: %s',
			async (_name, targets, message) => {
				// Перечитанное состояние ещё прежнее: ключ известен только из ответа.
				api.protonRefresh.mockResolvedValue(proton({ publicKey: 'NewKeyNewKeyNewKey=' }));
				mount({}, targets);
				await fireEvent.click(btn(m.freevpn_proton_refresh_link()));
				await waitFor(() => expect(get(notifications).map((n) => n.message)).toEqual([message()]));
			},
		);

		it('is not offered for own configs', () => {
			mount({ proton: proton({ source: 'custom', certExpires: undefined }) });
			expect(screen.queryByRole('button', { name: m.proton_rekey() })).toBeNull();
		});
	});

	it('marks an expired key and says what to press', () => {
		mount({ proton: proton({ certExpires: '2026-01-05T10:00:00Z' }) });
		const alert = screen.getByRole('alert');
		expect(alert.textContent).toContain(m.proton_expired());
		expect(alert.textContent).toContain(m.proton_advice_rekey());
		const row = screen.getByText(m.freevpn_proton_row_cert()).closest('.kv-row')!;
		expect(row.querySelector('.kv-value')?.textContent?.trim()).toMatch(/^истёк \d/);
	});

	it('judges the expiry by the clock of the router, not of the browser', () => {
		noteServerDate('Tue, 05 Jan 2100 10:00:00 GMT');
		try {
			mount();
			expect(screen.getByRole('alert').textContent).toContain(m.proton_expired());
		} finally {
			noteServerDate(new Date().toUTCString());
		}
	});

	it('keeps a failure that came while another tab was open', async () => {
		let fail!: (e: Error) => void;
		api.protonRefresh.mockReturnValue(new Promise((_, reject) => (fail = reject)));
		const st = mount();
		await fireEvent.click(btn(m.freevpn_proton_refresh_link()));
		cleanup();
		fail(new Error('Proton не отвечает'));
		await waitFor(() => expect(st.protonBusy).toBe(false));
		render(ProtonAccountSection, { st });
		expect(screen.getByRole('alert').textContent).toContain(
			m.failure_action({ action: m.proton_fail_refresh(), reason: 'Proton не отвечает' }),
		);
	});

	it('shows why the automatic renewal failed and that the tunnel waits for the new key', () => {
		const waiting = proton({ oldKeys: ['old='] });
		mount({ protonError: 'API Proton не отвечает', protonMoveError: 'туннель «ProtonVPN» выключен', proton: waiting });
		// Что нажать, говорит сама причина: своих советов панель не добавляет.
		expect(screen.getAllByRole('alert').map((a) => a.textContent?.trim())).toEqual([
			m.failure_action({ action: m.proton_move_waiting(), reason: 'туннель «ProtonVPN» выключен' }),
			m.failure_action({ action: m.proton_fail_renew(), reason: 'API Proton не отвечает' }),
		]);
		cleanup();

		mount({ proton: waiting });
		expect(screen.getByRole('alert').textContent).toBe(m.proton_move_pending());
	});

	it('deletes after confirmation when there is no Proton tunnel', async () => {
		api.protonDelete.mockResolvedValue(undefined);
		mount();
		await fireEvent.click(btn(m.proton_delete_key()));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole<HTMLButtonElement>('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.protonDelete).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('closes the confirmation and reports the error when delete fails', async () => {
		api.protonDelete.mockRejectedValue(new Error('boom'));
		mount();
		await fireEvent.click(btn(m.proton_delete_key()));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole<HTMLButtonElement>('button', { name: m.common_delete() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(screen.getByRole('alert').textContent).toContain(m.proton_fail_delete());
	});

	it('route row shows the scanner route and «изменить» opens the route choice in the section', async () => {
		mount();
		expect(screen.getByText(m.warpscout_route_auto_named({ name: 'Provider' }))).toBeTruthy();
		expect(document.querySelector('.route-field')).toBeNull();
		await fireEvent.click(btn(m.freevpn_proton_route_change()));
		expect(document.querySelector('.route-field')).not.toBeNull();
		expect(screen.getByText(m.freevpn_route_label())).toBeTruthy();
	});

	it('says that the tunnel moves to the key of a new source by itself', async () => {
		mount({}, [protonTunnel]);
		const hint = () => screen.queryByText(m.proton_replace_tunnel({ name: 'ProtonVPN' }));
		expect(hint()).toBeNull();
		await fireEvent.click(btn(m.freevpn_proton_replace_link()));
		expect(hint()).toBeTruthy();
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

	describe('pasted private keys', () => {
		async function paste(): Promise<FreeVpnState> {
			const st = mount();
			await fireEvent.click(btn(m.freevpn_proton_replace_link()));
			await fireEvent.input(screen.getByRole('textbox'), { target: { value: '[Interface]\nPrivateKey = secret-a\n' } });
			expect(st.protonConfs).toContain('secret-a');
			return st;
		}
		async function connectFree(): Promise<void> {
			await fireEvent.click(screen.getByRole('checkbox'));
			await fireEvent.click(btn(m.proton_free_connect()));
		}

		it('are forgotten when the change of the source is cancelled', async () => {
			const st = await paste();
			await fireEvent.click(btn(m.freevpn_proton_replace_cancel()));
			expect(st.protonConfs).toBe('');
		});

		it('are forgotten once ProtonVPN Free is connected instead', async () => {
			api.protonConnect.mockResolvedValue(proton());
			const st = await paste();
			await connectFree();
			await waitFor(() => expect(st.protonConfs).toBe(''));
		});

		it('stay when the connection is refused', async () => {
			api.protonConnect.mockRejectedValue(new Error('отказ'));
			const st = await paste();
			await connectFree();
			await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('отказ'));
			expect(st.protonConfs).toContain('secret-a');
		});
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
			api.protonConnect.mockResolvedValue(proton());
			mount({ proton: undefined });
			const connect = btn(m.proton_free_connect());
			expect(connect.disabled).toBe(true);
			await fireEvent.click(screen.getByRole('checkbox'));
			expect(connect.disabled).toBe(false);
			await fireEvent.click(connect);
			await waitFor(() => expect(api.protonConnect).toHaveBeenCalledWith(true));
			await waitFor(() => expect(api.warpscoutState).toHaveBeenCalled());
			await waitFor(() => expect(get(notifications).some((n) => n.message === m.proton_connected())).toBe(true));
		});

		it('«Импортировать (N)» imports the pasted configs', async () => {
			api.protonImport.mockResolvedValue(proton({ source: 'custom' }));
			mount({ proton: undefined });
			const area = screen.getByRole<HTMLTextAreaElement>('textbox');
			await fireEvent.input(area, { target: { value: '[Interface]\nPrivateKey = a\n\n[Interface]\nPrivateKey = b\n' } });
			await fireEvent.click(btn(m.proton_custom_import({ count: 2 })));
			await waitFor(() => expect(api.protonImport).toHaveBeenCalledTimes(1));
			expect(api.protonImport.mock.calls[0][0]).toHaveLength(2);
			// Ключи больше не нужны и в памяти.
			await waitFor(() => expect(area.value).toBe(''));
		});

		it('keeps the pasted configs while another tab is open, but only in memory', async () => {
			const st = mount({ proton: undefined });
			const conf = '[Interface]\nPrivateKey = secret-a\n';
			await fireEvent.input(screen.getByRole('textbox'), { target: { value: conf } });
			cleanup();
			render(ProtonAccountSection, { st });
			expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe(conf);
			expect(JSON.stringify({ ...localStorage })).not.toContain('secret-a');
		});

		it('reports a failed connect and keeps the plate', async () => {
			api.protonConnect.mockRejectedValue(new Error('boom'));
			mount({ proton: undefined });
			await fireEvent.click(screen.getByRole('checkbox'));
			await fireEvent.click(btn(m.proton_free_connect()));
			await waitFor(() => expect(screen.getByRole('alert').textContent).toContain(m.proton_fail_connect()));
			expect(screen.getByText(m.proton_free_title())).toBeTruthy();
		});
	});
});
