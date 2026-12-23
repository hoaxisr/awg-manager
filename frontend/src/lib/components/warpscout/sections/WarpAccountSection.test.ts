import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { notifications } from '$lib/stores/notifications';
import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import type { WarpAccount, WarpScoutState, WarpTunnelRef } from '$lib/types/warpscout';

// Вкладки окна «Импорт / Прокси» следят за шириной через ResizeObserver; в jsdom его нет.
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
	warpscoutState: vi.fn(),
	warpscoutTargets: vi.fn(),
	warpscoutRegister: vi.fn(),
	warpscoutImportAccount: vi.fn(),
	warpscoutLicense: vi.fn(),
	warpscoutDeleteAccount: vi.fn(),
	warpscoutSetAddress: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import { createFreeVpnState, type FreeVpnState } from '../freeVpnState.svelte';
import WarpAccountSection from './WarpAccountSection.svelte';
import { expectEditorDescription, expectFieldHelp } from '../fieldHelp.test-helper';

function account(over: Partial<WarpAccount> = {}): WarpAccount {
	return {
		id: '5f2a9c1e-7d3b-4a68-9e0f-c81e00112233',
		warpPlus: false,
		accountType: 'free',
		addressV4: '172.16.0.2',
		addressV6: '',
		publicKey: 'pub',
		peerPublicKey: 'peer',
		createdAt: '2026-11-12T10:00:00Z',
		...over,
	};
}

function scoutState(over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: account(),
		accountUnreadable: false,
		defaultWan: 'ppp0',
		routes: [],
		config: {
			profileMode: 'single',
			profiles: [],
			awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
		},
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history: [],
		usedIpv4: ['172.16.0.2'],
		...over,
	};
}

function mount(over: Partial<WarpScoutState> = {}, targets: WarpTunnelRef[] = []): FreeVpnState {
	const st = createFreeVpnState();
	const s = scoutState(over);
	st.ws = s;
	st.targets = targets;
	api.warpscoutState.mockResolvedValue(s);
	render(WarpAccountSection, { st });
	return st;
}

const link = (name: string) => screen.getByRole('button', { name });

describe('WarpAccountSection', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
	});
	afterEach(cleanup);

	it('shows the Free account rows with a shortened device id', () => {
		mount();
		expect(screen.getByText('WARP Free')).toBeTruthy();
		expect(screen.getByText('172.16.0.2')).toBeTruthy();
		const dev = screen.getByTitle('5f2a9c1e-7d3b-4a68-9e0f-c81e00112233');
		expect(dev.textContent).toBe('5f2a9c1e…2233');
		expect(screen.getByText(m.warpscout_acct_encrypted())).toBeTruthy();
		expect(screen.queryByText(m.warpscout_acct_imported_pill())).toBeNull();
	});

	it('shows WARP+, unconfirmed and imported badges', () => {
		cleanup();
		mount({ account: account({ warpPlus: true, imported: true }) });
		expect(screen.getByText('WARP+')).toBeTruthy();
		expect(screen.getByText(m.warpscout_acct_imported_pill())).toBeTruthy();
		cleanup();
		mount({ account: account({ licenseUnverified: true }) });
		expect(screen.getByText(m.warpscout_acct_unverified_pill())).toBeTruthy();
		expect(screen.getByText(m.warpscout_license_unverified_hint())).toBeTruthy();
	});

	it('offers the five account links', () => {
		mount();
		for (const name of [
			m.freevpn_acct_change_address(),
			m.freevpn_acct_license_link(),
			m.freevpn_acct_alt_link(),
			m.warpscout_reissue_btn(),
			m.common_delete(),
		]) {
			expect(link(name)).toBeTruthy();
		}
	});

	it('blocks reissue and delete while the key is in use or the check failed', () => {
		mount({ accountKeyInUseBy: 'WARP HEL' });
		expect((link(m.warpscout_reissue_btn()) as HTMLButtonElement).disabled).toBe(true);
		expect((link(m.common_delete()) as HTMLButtonElement).disabled).toBe(true);
		expect(screen.getByText(m.warpscout_acct_key_in_use_warn({ name: 'WARP HEL' }))).toBeTruthy();
		cleanup();
		mount({ accountKeyCheckError: 'boom' });
		expect((link(m.warpscout_reissue_btn()) as HTMLButtonElement).disabled).toBe(true);
		expect(screen.getByText(m.warpscout_acct_key_check_err({ err: 'boom' }))).toBeTruthy();
	});

	it('without an account shows the notice and registers on demand', async () => {
		api.warpscoutRegister.mockResolvedValue(account());
		mount({ account: null });
		expect(screen.getByText(m.freevpn_acct_none())).toBeTruthy();
		await fireEvent.click(link(m.warpscout_register_btn()));
		await waitFor(() => expect(api.warpscoutRegister).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(api.warpscoutState).toHaveBeenCalled());
		expect(get(notifications).some((n) => n.message === m.warpscout_acct_registered())).toBe(true);
	});

	it('without an account offers both ways to get one', () => {
		mount({ account: null });
		expect(link(m.warpscout_register_btn())).toBeTruthy();
		expect(link(m.freevpn_acct_alt_link())).toBeTruthy();
		expect(screen.queryByText(m.freevpn_acct_row_account())).toBeNull();
	});

	it('reports a failed registration with its reason', async () => {
		api.warpscoutRegister.mockRejectedValue(new Error('Cloudflare не отвечает'));
		mount({ account: null });
		await fireEvent.click(link(m.warpscout_register_btn()));
		const message = m.failure_action({ action: m.freevpn_fail_register(), reason: 'Cloudflare не отвечает' });
		await waitFor(() => expect(get(notifications).some((n) => n.type === 'error' && n.message === message)).toBe(true));
	});

	it('suggests a free IPv4, saves it and closes the address editor', async () => {
		api.warpscoutSetAddress.mockImplementation(async (addressV4: string) => account({ addressV4 }));
		mount({}, [
			{
				mode: 'kernel',
				id: 't1',
				name: 'WARP HEL',
				iface: 'nwg3',
				endpoint: '162.159.192.1:2408',
				addressV4: '172.16.0.2',
				isWarp: true,
				running: true,
				protected: false,
			},
		]);
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		const input = await screen.findByLabelText(m.warpscout_acct_ipv4());
		await fireEvent.click(await screen.findByRole('button', { name: /172\.16\.0\.3/ }));
		expect((input as HTMLInputElement).value).toBe('172.16.0.3');
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.warpscoutSetAddress).toHaveBeenCalledWith('172.16.0.3'));
		await waitFor(() => expect(screen.queryByLabelText(m.warpscout_acct_ipv4())).toBeNull());
	});

	it('describes the drawers and hides field explanations behind «?»', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		await screen.findByLabelText(m.warpscout_acct_ipv4());
		expectEditorDescription(m.freevpn_acct_change_address(), m.freevpn_drawer_desc_address());
		await expectFieldHelp(m.warpscout_acct_ipv4(), m.warpscout_ipv4_hint());
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		await fireEvent.click(link(m.freevpn_acct_license_link()));
		await screen.findByRole('dialog');
		expectEditorDescription(m.freevpn_acct_license_link(), m.freevpn_drawer_desc_license());
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		await fireEvent.click(link(m.freevpn_acct_alt_link()));
		await screen.findByRole('dialog');
		expectEditorDescription(m.warpscout_alt_modal_title(), m.freevpn_drawer_desc_alt());
		await expectFieldHelp(m.warpscout_import_paste_label(), m.warpscout_import_hint());
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_alt_tab_proxy() }));
		await expectFieldHelp(m.warpscout_proxy_url_label(), m.warpscout_proxy_hint());
		await expectFieldHelp(m.warpscout_relay_url_label(), m.warpscout_relay_hint());
	});

	it('asks to discard edits on Cancel and keeps the editor on "stay"', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		const input = await screen.findByLabelText(m.warpscout_acct_ipv4());
		await fireEvent.input(input, { target: { value: '172.16.0.9' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.routing_page_stay() }));
		expect(screen.queryByText(m.editor_discard_title())).toBeNull();
		expect(screen.getByLabelText<HTMLInputElement>(m.warpscout_acct_ipv4()).value).toBe('172.16.0.9');

		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await fireEvent.click(await screen.findByRole('button', { name: m.editor_discard_confirm() }));
		await waitFor(() => expect(screen.queryByLabelText(m.warpscout_acct_ipv4())).toBeNull());
		expect(api.warpscoutSetAddress).not.toHaveBeenCalled();
	});

	it('opens the light editors as one-column router-style windows', async () => {
		mount();
		for (const name of [m.freevpn_acct_change_address(), m.freevpn_acct_license_link(), m.freevpn_acct_alt_link()]) {
			await fireEvent.click(link(name));
			const dlg = await screen.findByRole('dialog');
			expect(dlg.querySelector('.modal-card')?.classList.contains('modal-editor')).toBe(true);
			expect(dlg.querySelector<HTMLElement>('.modal-card')!.style.maxWidth).toContain('560px');
			expect(dlg.querySelector('.editor-cols')).toBeNull();
			expect(dlg.querySelectorAll('.editor-col')).toHaveLength(1);
			// Основная кнопка первой, «Отмена» за ней.
			const buttons = [...dlg.querySelectorAll<HTMLButtonElement>('.modal-footer button')];
			expect(buttons.at(-1)?.textContent?.trim()).toBe(m.common_cancel());
			await fireEvent.click(within(dlg).getByRole('button', { name: m.common_cancel() }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		}
	});

	it('moves focus into the editor and returns it to the opener on Esc and Cancel', async () => {
		mount();
		const alt = link(m.freevpn_acct_alt_link());
		alt.focus();
		await fireEvent.click(alt);
		const dlg = await screen.findByRole('dialog');
		await waitFor(() => expect(dlg.contains(document.activeElement)).toBe(true));
		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(document.activeElement).toBe(alt);

		const address = link(m.freevpn_acct_change_address());
		address.focus();
		await fireEvent.click(address);
		// Фокус в самом поле, а не на «?» его подписи (она стоит в DOM раньше).
		const ipv4 = await screen.findByLabelText<HTMLInputElement>(m.warpscout_acct_ipv4());
		await waitFor(() => expect(document.activeElement).toBe(ipv4));
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(document.activeElement).toBe(address);
	});

	it('closes the editor on Cancel without edits and without a question', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		await screen.findByLabelText(m.warpscout_acct_ipv4());
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(screen.queryByText(m.editor_discard_title())).toBeNull();
		await waitFor(() => expect(screen.queryByLabelText(m.warpscout_acct_ipv4())).toBeNull());
	});

	it('keeps the address draft when the account is refreshed under the open editor', async () => {
		const st = mount();
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		const input = await screen.findByLabelText<HTMLInputElement>(m.warpscout_acct_ipv4());
		await fireEvent.input(input, { target: { value: '172.16.0.9' } });
		st.ws = scoutState({ account: account({ addressV4: '172.16.0.5' }) });
		await new Promise((r) => setTimeout(r, 0));
		expect(input.value).toBe('172.16.0.9');
	});

	it('binds a WARP+ key and reports the tier', async () => {
		api.warpscoutLicense.mockResolvedValue(account({ warpPlus: true }));
		mount();
		await fireEvent.click(link(m.freevpn_acct_license_link()));
		const input = await screen.findByLabelText(m.warpscout_license_label());
		await fireEvent.input(input, { target: { value: ' key-123 ' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_license_bind() }));
		await waitFor(() => expect(api.warpscoutLicense).toHaveBeenCalledWith('key-123'));
		expect(get(notifications).some((n) => n.message === m.warpscout_license_plus_applied())).toBe(true);
	});

	it('explains instead of showing the license field when the account has no token', async () => {
		mount({ account: account({ hasToken: false, imported: true }) });
		await fireEvent.click(link(m.freevpn_acct_license_link()));
		expect(await screen.findByText(m.warpscout_acct_notoken_hint())).toBeTruthy();
		expect(screen.queryByLabelText(m.warpscout_license_label())).toBeNull();
	});

	it('imports a conf after confirming the replacement of the account', async () => {
		api.warpscoutImportAccount.mockResolvedValue(account());
		mount();
		await fireEvent.click(link(m.freevpn_acct_alt_link()));
		const raw = (await screen.findByRole('textbox'));
		await fireEvent.input(raw, { target: { value: '[Interface]\nPrivateKey = x' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_import_btn() }));
		await screen.findByText(m.warpscout_confirm_import_title());
		await fireEvent.click(screen.getAllByRole('button', { name: m.warpscout_import_btn() }).at(-1)!);
		await waitFor(() => expect(api.warpscoutImportAccount).toHaveBeenCalledWith('[Interface]\nPrivateKey = x'));
	});

	it('registers through a proxy from the second tab', async () => {
		api.warpscoutRegister.mockResolvedValue(account());
		mount({ account: null });
		await fireEvent.click(link(m.freevpn_acct_alt_link()));
		await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_alt_tab_proxy() }));
		const proxy = document.getElementById('warp-proxy-url') as HTMLInputElement;
		await fireEvent.input(proxy, { target: { value: 'socks5://10.0.0.1:1080' } });
		await fireEvent.click(screen.getAllByRole('button', { name: m.warpscout_proxy_register_btn() }).at(-1)!);
		await waitFor(() =>
			expect(api.warpscoutRegister).toHaveBeenCalledWith({ proxyUrl: 'socks5://10.0.0.1:1080', relayUrl: undefined }),
		);
	});

	it('reissues and deletes only after confirmation', async () => {
		api.warpscoutRegister.mockResolvedValue(account());
		api.warpscoutDeleteAccount.mockResolvedValue(undefined);
		mount();
		await fireEvent.click(link(m.warpscout_reissue_btn()));
		expect(api.warpscoutRegister).not.toHaveBeenCalled();
		const dlg = await screen.findByText(m.warpscout_confirm_reissue_title());
		expect(dlg).toBeTruthy();
		const confirm = screen.getAllByRole('button', { name: m.warpscout_reissue_btn() }).at(-1)!;
		await fireEvent.click(confirm);
		await waitFor(() => expect(api.warpscoutRegister).toHaveBeenCalledTimes(1));

		await waitFor(() => expect(screen.queryByText(m.warpscout_confirm_reissue_title())).toBeNull());
		await fireEvent.click(link(m.common_delete()));
		expect(api.warpscoutDeleteAccount).not.toHaveBeenCalled();
		const del = screen.getAllByRole('button', { name: m.common_delete() }).at(-1)!;
		await fireEvent.click(del);
		await waitFor(() => expect(api.warpscoutDeleteAccount).toHaveBeenCalledTimes(1));
	});
	describe('proxy and relay registration', () => {
		async function openProxyTab(over: Partial<WarpScoutState> = {}) {
			mount(over);
			await fireEvent.click(link(m.freevpn_acct_alt_link()));
			await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_alt_tab_proxy() }));
		}
		const submit = () => screen.getAllByRole('button', { name: m.warpscout_proxy_register_btn() }).at(-1)!;

		it('warns about the relay, registers with both addresses and clears the form on reopen', async () => {
			api.warpscoutRegister.mockResolvedValue(account());
			await openProxyTab({ account: null });
			expect(screen.getByText(m.warpscout_relay_trust_warn())).toBeTruthy();
			await fireEvent.input(document.getElementById('warp-proxy-url')!, {
				target: { value: 'socks5://alice:topsecret@127.0.0.1:1080' },
			});
			await fireEvent.input(document.getElementById('warp-relay-url')!, {
				target: { value: 'https://warp-relay.example.com' },
			});
			await fireEvent.click(submit());
			await waitFor(() =>
				expect(api.warpscoutRegister).toHaveBeenCalledWith({
					proxyUrl: 'socks5://alice:topsecret@127.0.0.1:1080',
					relayUrl: 'https://warp-relay.example.com',
				}),
			);
			await waitFor(() => expect(document.getElementById('warp-proxy-url')).toBeNull());
			await fireEvent.click(link(m.freevpn_acct_alt_link()));
			await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_alt_tab_proxy() }));
			expect((document.getElementById('warp-proxy-url') as HTMLInputElement).value).toBe('');
			expect((document.getElementById('warp-relay-url') as HTMLInputElement).value).toBe('');
		});

		it('does not promise to keep WARP+ when registering over an account via relay', async () => {
			await openProxyTab();
			await fireEvent.input(document.getElementById('warp-relay-url')!, {
				target: { value: 'https://warp-relay.example.com' },
			});
			await fireEvent.click(submit());
			expect(await screen.findByText(m.warpscout_confirm_relay_msg())).toBeTruthy();
			expect(screen.queryByText(m.warpscout_confirm_reissue_msg())).toBeNull();
			expect(api.warpscoutRegister).not.toHaveBeenCalled();
		});

		it('promises to keep WARP+ when reissuing via proxy only', async () => {
			await openProxyTab();
			await fireEvent.input(document.getElementById('warp-proxy-url')!, {
				target: { value: 'socks5://127.0.0.1:1080' },
			});
			await fireEvent.click(submit());
			expect(await screen.findByText(m.warpscout_confirm_reissue_msg())).toBeTruthy();
			expect(screen.queryByText(m.warpscout_confirm_relay_msg())).toBeNull();
		});

		it('locks proxy registration when the key check failed', async () => {
			await openProxyTab({ accountKeyCheckError: 'rci unavailable' });
			await fireEvent.input(document.getElementById('warp-proxy-url')!, {
				target: { value: 'socks5://127.0.0.1:1080' },
			});
			expect(submit().hasAttribute('disabled')).toBe(true);
		});
	});

	it('names the tunnel that keeps the old key when importing over an account in use', async () => {
		mount({ accountKeyInUseBy: 'WARP Live' });
		await fireEvent.click(link(m.freevpn_acct_alt_link()));
		await fireEvent.input(await screen.findByRole('textbox'), { target: { value: '[Interface]\nPrivateKey = x' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_import_btn() }));
		expect(await screen.findByText(m.warpscout_confirm_import_in_use_msg({ name: 'WARP Live' }))).toBeTruthy();
		expect(api.warpscoutImportAccount).not.toHaveBeenCalled();
	});

	it('warns and refreshes the tier when the license could not be verified', async () => {
		const unverified = account({ licenseUnverified: true, accountType: '' });
		api.warpscoutLicense.mockResolvedValue(unverified);
		const st = mount();
		api.warpscoutState.mockResolvedValue(scoutState({ account: unverified }));
		await fireEvent.click(link(m.freevpn_acct_license_link()));
		await fireEvent.input(await screen.findByLabelText(m.warpscout_license_label()), { target: { value: '1111' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_license_bind() }));
		await waitFor(() =>
			expect(get(notifications).some((n) => n.type === 'warning' && n.message === m.warpscout_license_unverified())).toBe(true),
		);
		await waitFor(() => expect(st.ws?.account?.licenseUnverified).toBe(true));
		expect(await screen.findByText(m.warpscout_acct_unverified_pill())).toBeTruthy();
	});

	it('warns when Cloudflare keeps the free tier after binding a key', async () => {
		api.warpscoutLicense.mockResolvedValue(account({ licenseUnverified: false }));
		mount();
		await fireEvent.click(link(m.freevpn_acct_license_link()));
		await fireEvent.input(await screen.findByLabelText(m.warpscout_license_label()), { target: { value: 'free-key' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_license_bind() }));
		await waitFor(() =>
			expect(get(notifications).some((n) => n.type === 'warning' && n.message === m.warpscout_license_free_tier())).toBe(true),
		);
	});
	it('asks to discard on Esc in a dirty address editor', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		await fireEvent.input(await screen.findByLabelText(m.warpscout_acct_ipv4()), { target: { value: '172.16.0.9' } });
		await fireEvent.keyDown(document, { key: 'Escape' });
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		expect(screen.queryByLabelText(m.warpscout_acct_ipv4())).not.toBeNull();
	});

	it('keeps the drawer open on Esc while the discard question is shown', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_license_link()));
		await fireEvent.input(await screen.findByLabelText(m.warpscout_license_label()), { target: { value: 'k' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await screen.findByText(m.editor_discard_title());
		await fireEvent.keyDown(document, { key: 'Escape' });
		// Esc снял только верхнее окно: вопроса нет, окно ключа и введённое на месте.
		await waitFor(() => expect(screen.queryByText(m.editor_discard_title())).toBeNull());
		expect(screen.getByLabelText<HTMLInputElement>(m.warpscout_license_label()).value).toBe('k');
	});

	it('asks to discard a typed license key and closes on confirm', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_license_link()));
		await fireEvent.input(await screen.findByLabelText(m.warpscout_license_label()), { target: { value: 'k' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await fireEvent.click(await screen.findByRole('button', { name: m.editor_discard_confirm() }));
		await waitFor(() => expect(screen.queryByLabelText(m.warpscout_license_label())).toBeNull());
		expect(api.warpscoutLicense).not.toHaveBeenCalled();
	});

	it('asks to discard typed import text in the alt drawer', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_alt_link()));
		await fireEvent.input(await screen.findByRole('textbox'), { target: { value: '[Interface]' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await fireEvent.click(await screen.findByRole('button', { name: m.editor_discard_confirm() }));
		await waitFor(() => expect(screen.queryByRole('textbox')).toBeNull());
		expect(api.warpscoutImportAccount).not.toHaveBeenCalled();
	});

	it('keeps the alt drawer open on Esc while the import confirmation is open', async () => {
		mount();
		await fireEvent.click(link(m.freevpn_acct_alt_link()));
		await fireEvent.input(await screen.findByRole('textbox'), { target: { value: '[Interface]' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_import_btn() }));
		await screen.findByText(m.warpscout_confirm_import_title());
		await fireEvent.keyDown(document, { key: 'Escape' });
		expect(screen.queryByRole('textbox')).not.toBeNull();
		expect(screen.queryByText(m.editor_discard_title())).toBeNull();
	});

	it('disables the drawer links while an account request is running', async () => {
		let release!: () => void;
		api.warpscoutRegister.mockReturnValue(new Promise<void>((r) => (release = r)));
		mount();
		await fireEvent.click(link(m.warpscout_reissue_btn()));
		await fireEvent.click(screen.getAllByRole('button', { name: m.warpscout_reissue_btn() }).at(-1)!);
		await waitFor(() => expect((link(m.freevpn_acct_alt_link()) as HTMLButtonElement).disabled).toBe(true));
		expect((link(m.freevpn_acct_change_address()) as HTMLButtonElement).disabled).toBe(true);
		expect((link(m.freevpn_acct_license_link()) as HTMLButtonElement).disabled).toBe(true);
		release();
	});

	it('closes an open editor when the account disappears', async () => {
		const st = mount();
		await fireEvent.click(link(m.freevpn_acct_change_address()));
		await screen.findByLabelText(m.warpscout_acct_ipv4());
		st.ws = scoutState({ account: null });
		await waitFor(() => expect(screen.queryByLabelText(m.warpscout_acct_ipv4())).toBeNull());
	});

	it('shows the account type for a non-free, non-plus account', () => {
		mount({ account: account({ accountType: 'limited' }) });
		expect(screen.getByText('limited')).toBeTruthy();
		expect(screen.queryByText('WARP Free')).toBeNull();
	});

	it('shows WARP Free when the account type is empty', () => {
		mount({ account: account({ accountType: '' }) });
		expect(screen.getByText('WARP Free')).toBeTruthy();
	});
});
