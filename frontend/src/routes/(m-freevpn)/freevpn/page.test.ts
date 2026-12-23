// Интеграционные тесты страницы модуля freevpn (WARP-only):
// проверяют форму аккаунта, предупреждение о ключах чужих модулей перед перевыпуском,
// импортированный аккаунт с токеном и без токена (п. 7), маскировку none/custom (п. 6),
// частичное сохранение POST /config (п. 4), показ причины сетевой ошибки (п. 19) и 409 (п. 20),
// сохранение черновика при SSE-инвалидации и отсутствие UI сканера/find-junk/Proton/автопилота.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import {
	FreevpnApiError,
	defaultAwgParams,
	type FreevpnState,
	type FreevpnTargets,
	type PublicWarpAccount,
	type TunnelTarget,
} from '$lib/modules/freevpn';

const h = vi.hoisted(() => ({
	getState: vi.fn(),
	getTargets: vi.fn(),
	registerWarpAccount: vi.fn(),
	importWarpAccount: vi.fn(),
	setWarpLicense: vi.fn(),
	setWarpAddress: vi.fn(),
	deleteWarpAccount: vi.fn(),
	saveConfig: vi.fn(),
	applyTunnel: vi.fn(),
	exportWarpConf: vi.fn(),
	listeners: new Map<string, (reason?: string) => void>(),
	success: vi.fn(),
	warning: vi.fn(),
	error: vi.fn(),
}));

vi.mock('$lib/modules/freevpn/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/freevpn/api')>()),
	getState: h.getState,
	getTargets: h.getTargets,
	registerWarpAccount: h.registerWarpAccount,
	importWarpAccount: h.importWarpAccount,
	setWarpLicense: h.setWarpLicense,
	setWarpAddress: h.setWarpAddress,
	deleteWarpAccount: h.deleteWarpAccount,
	saveConfig: h.saveConfig,
	applyTunnel: h.applyTunnel,
	exportWarpConf: h.exportWarpConf,
}));

vi.mock('$lib/stores/storeRegistry', async (orig) => ({
	...(await orig<typeof import('$lib/stores/storeRegistry')>()),
	onResourceInvalidated: (resource: string, fn: (reason?: string) => void) => {
		h.listeners.set(resource, fn);
		return () => {
			h.listeners.delete(resource);
		};
	},
}));

vi.mock('$lib/stores/notifications', async (orig) => {
	const real = await orig<typeof import('$lib/stores/notifications')>();
	return {
		...real,
		notifications: {
			...real.notifications,
			success: h.success,
			warning: h.warning,
			error: h.error,
		},
	};
});

vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/freevpn') }) };
});

import Page from './+page.svelte';

async function flush() {
	for (let i = 0; i < 10; i += 1) await tick();
}

function requiredLabelMatcher(label: string): RegExp {
	const escaped = label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
	return new RegExp(`^${escaped}\\s*\\*?$`);
}

function makeAccount(over: Partial<PublicWarpAccount> = {}): PublicWarpAccount {
	return {
		id: '5f2a9c1e-7d3b-4a68-9e0f-c81e00112233',
		publicKey: 'pub-main',
		peerPublicKey: 'peer-cf',
		addressV4: '172.16.0.2',
		addressV6: '',
		clientId: '',
		accountType: 'free',
		warpPlus: false,
		licenseUnverified: false,
		hasToken: true,
		imported: false,
		createdAtUnix: 1700000000,
		tokenOrigin: 'official',
		...over,
	};
}

function makeState(over: Partial<FreevpnState> = {}): FreevpnState {
	return {
		account: makeAccount(),
		tunnelAccounts: [],
		config: { autoRename: true, awg: defaultAwgParams() },
		owned: ['t-1'],
		pendingOps: [],
		fetchAvailable: true,
		ready: true,
		...over,
	};
}

function makeTarget(over: Partial<TunnelTarget> = {}): TunnelTarget {
	return {
		mode: 'kernel',
		id: 't-1',
		name: 'WARP Main',
		iface: 'OpkgTun1',
		endpoint: '162.159.192.1:2408',
		addressV4: '172.16.0.2',
		isWarp: true,
		owned: true,
		running: true,
		protected: false,
		protectReason: '',
		...over,
	};
}

function makeTargets(over: Partial<FreevpnTargets> = {}): FreevpnTargets {
	return {
		targets: [makeTarget()],
		obfuscationSources: [],
		usedIpv4: ['172.16.0.2'],
		...over,
	};
}

async function mountPage(
	stateOver: Partial<FreevpnState> = {},
	targetsOver: Partial<FreevpnTargets> = {},
) {
	const st = makeState(stateOver);
	const tg = makeTargets(targetsOver);
	h.getState.mockResolvedValue(st);
	h.getTargets.mockResolvedValue(tg);
	render(Page);
	await flush();
	return { st, tg };
}

beforeEach(() => {
	vi.clearAllMocks();
	h.listeners.clear();
});

afterEach(cleanup);

describe('freevpn WARP-only page', () => {
	it('renders WARP account, obfuscation, tunnels and excludes scanner/Proton/autopilot UI', async () => {
		await mountPage();

		expect(screen.getByText('WARP Free')).toBeInTheDocument();
		expect(screen.getByText('WARP Main')).toBeInTheDocument();
		expect(screen.getByText(m.m_freevpn_reissue_other_modules_warn())).toBeInTheDocument();

		const text = document.body.textContent ?? '';
		expect(text).not.toContain('ProtonVPN');
		expect(text.toLowerCase()).not.toContain('awgm-fetch');
		expect(text.toLowerCase()).not.toContain('find-junk');
		expect(text.toLowerCase()).not.toContain('colos');
		expect(text).not.toContain('Код Colo');
		expect(text).not.toMatch(/autopilot|автопилот|сканер|сканир/i);
		expect(screen.queryByRole('button', { name: m.freevpn_obf_find() })).toBeNull();
	});

	it('warns about other modules keys in reissue confirmation modal', async () => {
		await mountPage();
		h.registerWarpAccount.mockResolvedValueOnce(makeAccount({ id: 'new-id' }));

		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_reissue_btn() }));
		await flush();

		const dialog = screen.getByRole('dialog');
		expect(within(dialog).getByText(new RegExp(m.m_freevpn_reissue_other_modules_warn().slice(0, 32)))).toBeInTheDocument();

		await fireEvent.click(within(dialog).getByRole('button', { name: m.warpscout_reissue_btn() }));
		await flush();

		expect(h.registerWarpAccount).toHaveBeenCalledWith({ force: true });
		expect(h.success).toHaveBeenCalledWith(m.warpscout_acct_registered());
	});

	it('allows license binding and deletion for imported account WITH token (item #7)', async () => {
		await mountPage({
			account: makeAccount({ imported: true, hasToken: true, tokenOrigin: 'official' }),
		});

		expect(screen.getByText(m.warpscout_acct_imported_pill())).toBeInTheDocument();

		h.setWarpLicense.mockResolvedValueOnce(makeAccount({ imported: true, hasToken: true, warpPlus: true }));
		await fireEvent.click(screen.getByRole('button', { name: m.freevpn_acct_license_link() }));
		await flush();

		const licenseInput = screen.getByLabelText(m.warpscout_license_label());
		await fireEvent.input(licenseInput, { target: { value: 'aaaa1111-bbbb2222-cccc3333' } });
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_license_bind() }));
		await flush();

		expect(h.setWarpLicense).toHaveBeenCalledWith('aaaa1111-bbbb2222-cccc3333');
		expect(h.success).toHaveBeenCalledWith(m.warpscout_license_plus_applied());

		h.deleteWarpAccount.mockResolvedValueOnce(undefined);
		const delBtn = screen.getByRole('button', { name: m.common_delete() });
		expect(delBtn).not.toBeDisabled();
		await fireEvent.click(delBtn);
		await flush();
		const dialog = screen.getByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_delete() }));
		await flush();

		expect(h.deleteWarpAccount).toHaveBeenCalledTimes(1);
	});

	it('shows no-token hint in license drawer for imported account WITHOUT token', async () => {
		await mountPage({
			account: makeAccount({ imported: true, hasToken: false, tokenOrigin: 'unknown' }),
		});

		await fireEvent.click(screen.getByRole('button', { name: m.freevpn_acct_license_link() }));
		await flush();

		expect(screen.getByText(m.warpscout_acct_notoken_hint())).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.warpscout_license_bind() })).toBeNull();
	});

	it('obfuscation editor exposes only none/custom profiles, keeps unsaved draft on invalidation, and saves partial config (items #4 & #6)', async () => {
		await mountPage();

		await fireEvent.click(screen.getByRole('button', { name: m.freevpn_obf_configure() }));
		await flush();

		const dialog = screen.getByRole('dialog');
		const sigTrigger = within(dialog).getByRole('button', { name: m.warpscout_awg_sig_label() });
		expect(sigTrigger).toHaveAttribute('aria-haspopup', 'listbox');
		expect(sigTrigger).toHaveTextContent(m.warpscout_sig_none());
		await fireEvent.click(sigTrigger);
		await flush();

		const listbox = screen.getByRole('listbox', { name: m.warpscout_awg_sig_label() });
		const opts = within(listbox).getAllByRole('option').map((o) => o.textContent?.trim() ?? '');
		expect(opts).toEqual([m.warpscout_sig_none(), m.warpscout_sig_custom()]);

		await fireEvent.click(within(listbox).getByRole('option', { name: m.warpscout_sig_custom() }));
		await flush();
		expect(sigTrigger).toHaveTextContent(m.warpscout_sig_custom());

		const i1Input = within(dialog).getByLabelText(
			requiredLabelMatcher(m.m_freevpn_i_packet_label({ slot: 'I1' })),
			{ selector: 'input' },
		);
		expect(i1Input).toBeRequired();
		await fireEvent.input(i1Input, { target: { value: '<b 0x1122>' } });
		await flush();

		// Фоновая инвалидация не должна затереть несохранённый ввод в открытом редакторе.
		h.listeners.get('freevpn.state')?.('external');
		await flush();
		expect(i1Input).toHaveValue('<b 0x1122>');

		h.saveConfig.mockResolvedValueOnce({
			autoRename: true,
			awg: { ...defaultAwgParams(), signatureProfile: 'custom', i1: '<b 0x1122>' },
		});
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await flush();

		expect(h.saveConfig).toHaveBeenCalledWith({
			awg: expect.objectContaining({ signatureProfile: 'custom', i1: '<b 0x1122>' }),
		});
		const sentPatch = h.saveConfig.mock.calls[0][0] as Record<string, unknown>;
		expect(Object.keys(sentPatch)).toEqual(['awg']);
	});

	it('surfaces actual network stderr reason on register failure (item #19)', async () => {
		await mountPage({ account: null });
		const emptyText = document.body.textContent ?? '';
		expect(emptyText).toContain(m.m_freevpn_acct_none());
		expect(emptyText).not.toMatch(/search|поиск/i);
		h.registerWarpAccount.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.upstream_error', 'TLS handshake timeout on primary host', 502),
		);

		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_register_btn() }));
		await flush();

		expect(h.error).toHaveBeenCalledTimes(1);
		const msg = String(h.error.mock.calls[0][0]);
		expect(msg.toLowerCase()).toContain('tls handshake timeout on primary host');
	});

	it('shows distinct 409 error on address conflict instead of generic busy (item #20)', async () => {
		await mountPage();
		h.setWarpAddress.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.address_in_use', '172.16.0.9 занят', 409),
		);

		await fireEvent.click(screen.getByRole('button', { name: m.freevpn_acct_change_address() }));
		await flush();

		const dialog = screen.getByRole('dialog');
		const ipInput = within(dialog).getByLabelText(m.warpscout_acct_ipv4());
		await fireEvent.input(ipInput, { target: { value: '172.16.0.9' } });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await flush();

		expect(h.error).toHaveBeenCalledTimes(1);
		const msg = String(h.error.mock.calls[0][0]).toLowerCase();
		expect(msg).toContain(m.m_freevpn_err_address_in_use().toLowerCase());
	});

	it('creates a WARP tunnel and shows license warnings without autopilot fields', async () => {
		await mountPage();
		h.applyTunnel.mockResolvedValueOnce({
			tunnelId: 't-new',
			name: 'WARP Edge',
			endpoint: '162.159.192.1:2408',
			accountReused: false,
			warnings: ['device_limit'],
		});

		await fireEvent.click(screen.getByRole('button', { name: m.m_freevpn_create_tunnel_btn() }));
		await flush();

		const dialog = screen.getByRole('dialog');
		const endpointInput = within(dialog).getByLabelText(
			requiredLabelMatcher(m.m_freevpn_endpoint_label()),
			{ selector: 'input' },
		);
		expect(endpointInput).toBeRequired();
		await fireEvent.input(endpointInput, {
			target: { value: '162.159.192.1:2408' },
		});
		expect(endpointInput).toHaveValue('162.159.192.1:2408');
		await fireEvent.input(within(dialog).getByLabelText(m.warpscout_field_name()), {
			target: { value: 'WARP Edge' },
		});
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_create() }));
		await flush();

		expect(h.applyTunnel).toHaveBeenCalledWith(
			expect.objectContaining({
				action: 'create',
				endpoint: '162.159.192.1:2408',
				mode: 'kernel',
				name: 'WARP Edge',
				protocol: 'awg',
			}),
		);
		expect(h.success).toHaveBeenCalledWith(m.warpscout_created_ok({ name: 'WARP Edge' }));
		expect(h.warning).toHaveBeenCalledWith(
			m.warpscout_created_license_warn({
				name: 'WARP Edge',
				reason: m.warpscout_license_warn_device_limit(),
			}),
		);
	});

	it('saves autoRename toggle via partial POST /config (item #4)', async () => {
		await mountPage();
		h.saveConfig.mockResolvedValueOnce({ autoRename: false, awg: defaultAwgParams() });

		const toggle = screen.getByRole('checkbox', { name: m.m_freevpn_autorename_label() });
		await fireEvent.click(toggle);
		await flush();

		expect(h.saveConfig).toHaveBeenCalledWith({ autoRename: false });
	});

	it('shows LoadError with retry button when initial load fails', async () => {
		h.getState.mockRejectedValueOnce(new FreevpnApiError('unavailable', 'starting', 503));
		h.getTargets.mockResolvedValueOnce(makeTargets());
		render(Page);
		await flush();

		expect(screen.getByRole('alert')).toBeInTheDocument();
		h.getState.mockResolvedValueOnce(makeState());
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		await flush();

		expect(screen.getByText('WARP Free')).toBeInTheDocument();
	});
});
