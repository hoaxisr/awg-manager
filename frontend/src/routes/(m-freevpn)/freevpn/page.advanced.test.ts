import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';

const h = vi.hoisted(() => ({
	getStatus: vi.fn(),
	getState: vi.fn(),
	getTargets: vi.fn(),
	applyTunnel: vi.fn(),
	startScan: vi.fn(),
	stopScan: vi.fn(),
	startFindJunk: vi.fn(),
	stopFindJunk: vi.fn(),
	applyFindJunk: vi.fn(),
	saveConfig: vi.fn(),
	resetStats: vi.fn(),
	clearHistory: vi.fn(),
	exportWarpConf: vi.fn(),
	registerWarpAccount: vi.fn(),
	importWarpAccount: vi.fn(),
	setWarpLicense: vi.fn(),
	setWarpAddress: vi.fn(),
	deleteWarpAccount: vi.fn(),
	connectProton: vi.fn(),
	importProton: vi.fn(),
	refreshProton: vi.fn(),
	deleteProton: vi.fn(),
	resource: '',
	invalidate: undefined as undefined | ((reason?: string) => void),
}));

vi.mock('$lib/i18n', () => {
	const target: Record<string, () => string> = {};
	const m = new Proxy(target, { get: (_target, prop) => () => String(prop) });
	const uiText = (t: string | (() => string) | null | undefined): string =>
		typeof t === 'function' ? t() : (t ?? '');
	return { m, uiText };
});

vi.mock('$lib/modules/freevpn', async (orig) => ({
	...(await orig<typeof import('$lib/modules/freevpn')>()),
	getStatus: h.getStatus,
	getState: h.getState,
	getTargets: h.getTargets,
	applyTunnel: h.applyTunnel,
	startScan: h.startScan,
	stopScan: h.stopScan,
	startFindJunk: h.startFindJunk,
	stopFindJunk: h.stopFindJunk,
	applyFindJunk: h.applyFindJunk,
	saveConfig: h.saveConfig,
	resetStats: h.resetStats,
	clearHistory: h.clearHistory,
	exportWarpConf: h.exportWarpConf,
	registerWarpAccount: h.registerWarpAccount,
	importWarpAccount: h.importWarpAccount,
	setWarpLicense: h.setWarpLicense,
	setWarpAddress: h.setWarpAddress,
	deleteWarpAccount: h.deleteWarpAccount,
	connectProton: h.connectProton,
	importProton: h.importProton,
	refreshProton: h.refreshProton,
	deleteProton: h.deleteProton,
}));

vi.mock('$lib/stores/storeRegistry', async (orig) => ({
	...(await orig<typeof import('$lib/stores/storeRegistry')>()),
	onResourceInvalidated: (key: string, fn: (reason?: string) => void) => {
		h.resource = key;
		h.invalidate = fn;
		return () => {};
	},
}));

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

import { m } from '$lib/i18n';
import {
	FreevpnApiError,
	FREEVPN_STATUS_RESOURCE,
	defaultAwgParams,
	defaultConfig,
	emptyFindJunkStatus,
	emptyScanStatus,
	type FindJunkStatus,
	type FreevpnState,
	type FreevpnTargets,
	type JunkAttempt,
	type ProfileStats,
	type ProtonServer,
	type PublicProtonAccount,
	type PublicWarpAccount,
	type ScanHit,
	type ScanStatus,
	type SwapEvent,
	type TunnelTarget,
} from '$lib/modules/freevpn';
import Page from './+page.svelte';

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (v: T) => void;
	reject: (e: unknown) => void;
}
function deferred<T>(): Deferred<T> {
	let resolve!: (v: T) => void;
	let reject!: (e: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

async function flush() {
	for (let i = 0; i < 20; i++) {
		await Promise.resolve();
		await tick();
	}
}

function button(name: string, root: HTMLElement = document.body): HTMLElement {
	return within(root).getByRole('button', { name });
}

function provider(name: string): HTMLElement {
	const el = document.querySelector<HTMLElement>(`[data-provider="${name}"]`);
	if (el === null) throw new Error(`provider ${name} not found`);
	return el;
}

function dataSection(name: string): HTMLElement {
	const el = document.querySelector<HTMLElement>(`[data-section="${name}"]`);
	if (el === null) throw new Error(`section ${name} not found`);
	return el;
}

function field(name: string): HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement {
	const el = document.querySelector<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>(
		`[data-field="${name}"]`,
	);
	if (el === null) throw new Error(`field ${name} not found`);
	return el;
}

function setValue(name: string, value: string): Promise<boolean> {
	return fireEvent.input(field(name), { target: { value } });
}

function selectValue(name: string, value: string): Promise<boolean> {
	return fireEvent.change(field(name), { target: { value } });
}

function toggle(name: string): Promise<boolean> {
	return fireEvent.click(field(name));
}

const refreshBtn = () => screen.getByRole('button', { name: m.m_freevpn_refresh() });

function warpAccount(over: Partial<PublicWarpAccount> = {}): PublicWarpAccount {
	return {
		id: 'acc-1',
		publicKey: 'pub-1',
		addressV4: '172.16.0.2',
		accountType: 'free',
		warpPlus: false,
		licenseUnverified: false,
		hasToken: true,
		imported: false,
		tokenOrigin: 'official',
		createdAtUnix: 1700000000,
		...over,
	};
}

function protonServer(over: Partial<ProtonServer> = {}): ProtonServer {
	return {
		name: 'NL-1',
		country: 'NL',
		city: 'Amsterdam',
		load: 12,
		endpoint: '198.51.100.1:51820',
		pingMs: 42,
		...over,
	};
}

function protonAccount(over: Partial<PublicProtonAccount> = {}): PublicProtonAccount {
	const servers = over.servers ?? [];
	return {
		source: 'free',
		publicKey: 'p-pub',
		serverCount: servers.length,
		certExpiresUnix: 1800000000,
		certRefreshUnix: 0,
		serversAtUnix: 0,
		hasSession: true,
		servers,
		...over,
	};
}

function target(over: Partial<TunnelTarget> = {}): TunnelTarget {
	return {
		mode: 'kernel',
		id: 't-warp',
		name: 'WARP',
		iface: 'OpkgTun0',
		endpoint: '198.51.100.1:2408',
		addressV4: '172.16.0.2',
		isWarp: true,
		isProton: false,
		running: true,
		protected: false,
		protectReason: '',
		...over,
	};
}

function emptyState(over: Partial<FreevpnState> = {}): FreevpnState {
	return {
		account: null,
		proton: null,
		ownedCount: 0,
		pendingOpsCount: 0,
		config: defaultConfig(),
		history: [],
		stats: {},
		scanner: emptyScanStatus(),
		findJunk: emptyFindJunkStatus(),
		scannerAvailable: false,
		fetchAvailable: true,
		ready: true,
		...over,
	};
}

function scanHit(over: Partial<ScanHit> = {}): ScanHit {
	return {
		awg: null,
		endpoint: '198.51.100.1:2408',
		handshakeMs: 20,
		pingMs: 40,
		colo: 'LED',
		loc: 'RU',
		warp: 'plus',
		tgOk: false,
		...over,
	};
}

function scanStatus(over: Partial<ScanStatus> = {}): ScanStatus {
	return { ...emptyScanStatus(), ...over };
}

function junkAttempt(over: Partial<JunkAttempt> = {}): JunkAttempt {
	return {
		attempt: 1,
		awg: defaultAwgParams(),
		profile: 'quic_initial',
		domain: 'example.com',
		working: 8,
		scanned: 8,
		total: 8,
		pct: 100,
		avgPingMs: 35,
		durationMs: 2100,
		incomplete: false,
		goodEnough: true,
		...over,
	};
}

function findJunkStatus(over: Partial<FindJunkStatus> = {}): FindJunkStatus {
	return { ...emptyFindJunkStatus(), ...over };
}

function emptyTargets(over: Partial<FreevpnTargets> = {}): FreevpnTargets {
	return { targets: [], obfuscationSources: [], ...over };
}

function event(over: Partial<SwapEvent> = {}): SwapEvent {
	return {
		atUnix: 1700000100,
		profileId: 'p1',
		profileName: 'Main',
		targetMode: 'kernel',
		targetId: 't-warp',
		reason: 'manual_swap',
		oldEndpoint: '198.51.100.1:2408',
		newEndpoint: '198.51.100.2:2408',
		colo: 'LED',
		loc: 'RU',
		pingMs: 42,
		ok: true,
		...over,
	};
}

function stats(over: Partial<ProfileStats> = {}): ProfileStats {
	return {
		profileId: 'p1',
		startedAtUnix: 1700000000,
		endpointSinceUnix: 1700000050,
		currentEndpoint: '198.51.100.2:2408',
		checksTotal: 10,
		checksOk: 9,
		checksFail: 1,
		swapsOk: 2,
		swapsFail: 1,
		downtimeSecsTotal: 30,
		minLatencyMs: 20,
		maxLatencyMs: 120,
		avgLatencyMs: 45,
		colos: { LED: 5 },
		samples: [],
		...over,
	};
}

beforeEach(() => {
	h.getStatus.mockReset();
	h.getState.mockReset();
	h.getTargets.mockReset();
	h.applyTunnel.mockReset();
	h.startScan.mockReset();
	h.stopScan.mockReset();
	h.startFindJunk.mockReset();
	h.stopFindJunk.mockReset();
	h.applyFindJunk.mockReset();
	h.saveConfig.mockReset();
	h.resetStats.mockReset();
	h.clearHistory.mockReset();
	h.exportWarpConf.mockReset();
	h.registerWarpAccount.mockReset();
	h.importWarpAccount.mockReset();
	h.setWarpLicense.mockReset();
	h.setWarpAddress.mockReset();
	h.deleteWarpAccount.mockReset();
	h.connectProton.mockReset();
	h.importProton.mockReset();
	h.refreshProton.mockReset();
	h.deleteProton.mockReset();
	h.resource = '';
	h.invalidate = undefined;

	h.getStatus.mockResolvedValue({ module: 'freevpn', ready: true });
	h.getState.mockResolvedValue(emptyState());
	h.getTargets.mockResolvedValue(emptyTargets());
	h.applyTunnel.mockResolvedValue({
		tunnelId: 't-new',
		name: 'WARP LED',
		endpoint: '198.51.100.10:2408',
		profileId: '',
		accountReused: false,
		warnings: [],
	});
	h.saveConfig.mockImplementation(async (cfg: unknown) => cfg);
	h.exportWarpConf.mockResolvedValue({
		filename: 'warp.conf',
		content: '[Interface]\nPrivateKey = TOP-SECRET\n',
	});
	h.resetStats.mockResolvedValue(undefined);
	h.clearHistory.mockResolvedValue(undefined);
	h.registerWarpAccount.mockResolvedValue(warpAccount());
	h.importWarpAccount.mockResolvedValue(warpAccount());
	h.setWarpLicense.mockResolvedValue(warpAccount());
	h.setWarpAddress.mockResolvedValue(warpAccount());
	h.deleteWarpAccount.mockResolvedValue(undefined);
	h.connectProton.mockResolvedValue(protonAccount());
	h.importProton.mockResolvedValue(protonAccount());
	h.refreshProton.mockResolvedValue(protonAccount());
	h.deleteProton.mockResolvedValue(undefined);
	h.startScan.mockResolvedValue(scanStatus({ runId: 1, running: true, owner: 'manual' }));
	h.stopScan.mockResolvedValue(undefined);
	h.startFindJunk.mockResolvedValue(
		findJunkStatus({ runId: 2, running: true, attempt: 0, maxAttempts: 10, thresholdPct: 95 }),
	);
	h.stopFindJunk.mockResolvedValue(undefined);
	h.applyFindJunk.mockResolvedValue(defaultAwgParams());
});

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

describe('freevpn page loading and invalidation', () => {
	it('loads status, state and targets on mount and refreshes them on invalidation', async () => {
		render(Page);
		await flush();
		expect(h.getStatus).toHaveBeenCalledTimes(1);
		expect(h.getState).toHaveBeenCalledTimes(1);
		expect(h.getTargets).toHaveBeenCalledTimes(1);
		expect(h.resource).toBe(FREEVPN_STATUS_RESOURCE);
		expect(h.applyTunnel).not.toHaveBeenCalled();
		expect(h.startScan).not.toHaveBeenCalled();
		expect(h.stopScan).not.toHaveBeenCalled();
		expect(h.startFindJunk).not.toHaveBeenCalled();
		expect(h.stopFindJunk).not.toHaveBeenCalled();
		expect(h.applyFindJunk).not.toHaveBeenCalled();
		expect(h.saveConfig).not.toHaveBeenCalled();
		expect(h.exportWarpConf).not.toHaveBeenCalled();
		expect(h.registerWarpAccount).not.toHaveBeenCalled();
		expect(h.connectProton).not.toHaveBeenCalled();

		h.invalidate!('changed');
		await flush();
		expect(h.getStatus).toHaveBeenCalledTimes(2);
		expect(h.getState).toHaveBeenCalledTimes(2);
		expect(h.getTargets).toHaveBeenCalledTimes(2);
	});

	it('shows state loading and mapped error without raw server text', async () => {
		const d = deferred<FreevpnState>();
		h.getState.mockReturnValueOnce(d.promise);
		render(Page);
		await flush();
		expect(screen.getByText(m.m_freevpn_state_loading())).toBeInTheDocument();
		d.reject(new FreevpnApiError('freevpn.storage_error', 'raw-secret-detail', 500));
		await flush();
		expect(screen.queryByText(m.m_freevpn_state_loading())).toBeNull();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_freevpn_err_server());
		expect(screen.queryByText('raw-secret-detail')).toBeNull();
		expect(document.querySelector('[data-provider="warp"]')).toBeNull();

		h.getState.mockResolvedValue(
			emptyState({ account: warpAccount(), scannerAvailable: true, fetchAvailable: false }),
		);
		await fireEvent.click(refreshBtn());
		await flush();
		expect(h.getState).toHaveBeenCalledTimes(2);
		expect(provider('warp')).toBeInTheDocument();
		expect(within(provider('warp')).getByText(m.m_freevpn_warp_scanner_yes())).toBeInTheDocument();
		expect(within(provider('warp')).getByText(m.m_freevpn_warp_fetch_no())).toBeInTheDocument();
	});

	it('shows targets error and recovers on manual refresh', async () => {
		h.getTargets.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.tunnels_unavailable', 'raw-core-error', 502),
		);
		render(Page);
		await flush();
		const tunnels = provider('warp-tunnels');
		expect(within(tunnels).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_err_unavailable(),
		);
		expect(screen.queryByText('raw-core-error')).toBeNull();

		h.getTargets.mockResolvedValue(emptyTargets());
		await fireEvent.click(refreshBtn());
		await flush();
		expect(within(tunnels).queryByRole('alert')).toBeNull();
		expect(within(tunnels).getByText(m.m_freevpn_tunnels_empty())).toBeInTheDocument();
	});
});

describe('freevpn page WARP account actions', () => {
	it('confirms reissue and delete before calling the API', async () => {
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		render(Page);
		await flush();
		const warp = provider('warp');

		await fireEvent.click(button(m.m_freevpn_warp_action_reissue(), warp));
		let dialog = within(warp).getByRole('alertdialog');
		expect(within(dialog).getByText(m.m_freevpn_warp_confirm_reissue_title())).toBeInTheDocument();
		expect(button(m.m_freevpn_warp_confirm_reissue_action(), dialog)).toBeEnabled();
		expect(within(dialog).queryByRole('button', { name: m.m_freevpn_action_delete() })).toBeNull();
		expect(h.registerWarpAccount).not.toHaveBeenCalled();
		await fireEvent.click(button(m.m_freevpn_action_cancel(), dialog));
		expect(within(warp).queryByRole('alertdialog')).toBeNull();

		await setValue('warp-relay', ' https://relay.example/ ');
		await fireEvent.click(button(m.m_freevpn_warp_action_reissue(), warp));
		dialog = within(warp).getByRole('alertdialog');
		expect(within(dialog).getByText(m.m_freevpn_warp_confirm_reissue_title())).toBeInTheDocument();
		expect(within(dialog).queryByRole('button', { name: m.m_freevpn_action_delete() })).toBeNull();
		await fireEvent.click(button(m.m_freevpn_warp_confirm_reissue_action(), dialog));
		await flush();
		expect(h.registerWarpAccount).toHaveBeenCalledWith({
			force: true,
			relayUrl: 'https://relay.example/',
		});
		expect(within(warp).queryByRole('alertdialog')).toBeNull();
		expect((field('warp-relay') as HTMLInputElement).value).toBe('');

		await fireEvent.click(button(m.m_freevpn_warp_action_delete(), warp));
		dialog = within(warp).getByRole('alertdialog');
		expect(within(dialog).getByText(m.m_freevpn_warp_confirm_delete_title())).toBeInTheDocument();
		expect(button(m.m_freevpn_action_delete(), dialog)).toBeEnabled();
		expect(within(dialog).queryByRole('button', { name: m.m_freevpn_warp_confirm_reissue_action() })).toBeNull();
		expect(h.deleteWarpAccount).not.toHaveBeenCalled();
		await fireEvent.click(button(m.m_freevpn_action_delete(), dialog));
		await flush();
		expect(h.deleteWarpAccount).toHaveBeenCalledTimes(1);
	});

	it('maps account action errors and clears secret inputs only on success', async () => {
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		h.registerWarpAccount.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.key_in_use', 'raw-key-secret', 409),
		);
		render(Page);
		await flush();
		const warp = provider('warp');
		await setValue('warp-relay', 'https://relay.example/');
		await fireEvent.click(button(m.m_freevpn_warp_action_register(), warp));
		await flush();
		expect(within(warp).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_key_in_use());
		expect(screen.queryByText('raw-key-secret')).toBeNull();
		expect((field('warp-relay') as HTMLInputElement).value).toBe('https://relay.example/');

		await setValue('warp-license', 'LICENSE-KEY');
		await fireEvent.click(button(m.m_freevpn_warp_action_license(), warp));
		await flush();
		expect(h.setWarpLicense).toHaveBeenCalledWith('LICENSE-KEY');
		expect((field('warp-license') as HTMLInputElement).value).toBe('');

		await setValue('warp-import', '[Interface]\nPrivateKey = secret');
		await fireEvent.click(button(m.m_freevpn_warp_action_import(), warp));
		await flush();
		expect(h.importWarpAccount).toHaveBeenCalledWith('[Interface]\nPrivateKey = secret');
		expect((field('warp-import') as HTMLTextAreaElement).value).toBe('');

		await setValue('warp-address', '172.16.0.9');
		await fireEvent.click(button(m.m_freevpn_warp_action_address(), warp));
		await flush();
		expect(h.setWarpAddress).toHaveBeenCalledWith('172.16.0.9');
	});

	it('validates and submits WARP interface/DNS route pair fail-closed', async () => {
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		render(Page);
		await flush();
		const warp = provider('warp');

		await setValue('warp-ifname', 'opkgtun10');
		await fireEvent.click(button(m.m_freevpn_warp_action_register(), warp));
		await flush();
		expect(within(warp).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_proton_route_pair_required(),
		);
		expect(h.registerWarpAccount).not.toHaveBeenCalled();

		await setValue('warp-ifname', '');
		await setValue('warp-dns', '1.1.1.1');
		await fireEvent.click(button(m.m_freevpn_warp_action_register(), warp));
		await flush();
		expect(within(warp).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_proton_route_pair_required(),
		);
		expect(h.registerWarpAccount).not.toHaveBeenCalled();

		await setValue('warp-ifname', '..');
		await fireEvent.click(button(m.m_freevpn_warp_action_register(), warp));
		await flush();
		expect(within(warp).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_ifname_invalid(),
		);

		await setValue('warp-ifname', 'opkgtun10');
		for (const badDns of ['0.0.0.0', '::', '224.0.0.1', 'ff02::1']) {
			await setValue('warp-dns', badDns);
			await fireEvent.click(button(m.m_freevpn_warp_action_register(), warp));
			await flush();
			expect(within(warp).getByRole('alert')).toHaveTextContent(
				m.m_freevpn_validation_proton_dns_invalid(),
			);
		}
		expect(h.registerWarpAccount).not.toHaveBeenCalled();

		await setValue('warp-relay', ' https://relay.example/ ');
		await setValue('warp-dns', '1.1.1.1, 2606:4700:4700::1111');
		await fireEvent.click(button(m.m_freevpn_warp_action_register(), warp));
		await flush();
		expect(h.registerWarpAccount).toHaveBeenCalledWith({
			force: false,
			relayUrl: 'https://relay.example/',
			ifname: 'opkgtun10',
			dns: ['1.1.1.1', '2606:4700:4700::1111'],
		});
		expect((field('warp-relay') as HTMLInputElement).value).toBe('');
		expect((field('warp-ifname') as HTMLInputElement).value).toBe('opkgtun10');
		expect((field('warp-dns') as HTMLInputElement).value).toBe(
			'1.1.1.1, 2606:4700:4700::1111',
		);
	});

	it('loads and saves persisted warpApiRoute and propagates it across license, import, delete and tunnel create', async () => {
		const cfgWithRoute = {
			...defaultConfig(),
			warpApiRoute: { ifname: 'opkgtun10', dns: ['1.1.1.1'] },
		};
		h.getState.mockResolvedValue(emptyState({ account: warpAccount(), config: cfgWithRoute }));
		render(Page);
		await flush();
		const warp = provider('warp');
		const tunnels = provider('warp-tunnels');

		expect((field('warp-ifname') as HTMLInputElement).value).toBe('opkgtun10');
		expect((field('warp-dns') as HTMLInputElement).value).toBe('1.1.1.1');

		await setValue('warp-license', 'PAID-KEY');
		await fireEvent.click(button(m.m_freevpn_warp_action_license(), warp));
		await flush();
		expect(h.setWarpLicense).toHaveBeenCalledWith('PAID-KEY', {
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		await setValue('warp-import', '[Interface]\nPrivateKey = secret');
		await fireEvent.click(button(m.m_freevpn_warp_action_import(), warp));
		await flush();
		expect(h.importWarpAccount).toHaveBeenCalledWith('[Interface]\nPrivateKey = secret', {
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		await fireEvent.click(button(m.m_freevpn_warp_action_delete(), warp));
		const dialog = within(warp).getByRole('alertdialog');
		await fireEvent.click(button(m.m_freevpn_action_delete(), dialog));
		await flush();
		expect(h.deleteWarpAccount).toHaveBeenCalledWith({
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		await setValue('warp-create-endpoint', '198.51.100.10:2408');
		await fireEvent.click(button(m.m_freevpn_action_create_tunnel(), tunnels));
		await flush();
		expect(h.applyTunnel).toHaveBeenCalledWith(
			expect.objectContaining({
				action: 'create',
				provider: 'warp',
				ifname: 'opkgtun10',
				dns: ['1.1.1.1'],
			}),
		);

		// Сохранение нового маршрута в config через кнопку сохранения.
		await setValue('warp-ifname', 'wg0');
		await setValue('warp-dns', '9.9.9.9');
		const saveBtn = warp.querySelector<HTMLButtonElement>('[data-action="save-warp-route"]');
		if (saveBtn === null) throw new Error('save-warp-route button not found');
		await fireEvent.click(saveBtn);
		await flush();
		expect(h.saveConfig).toHaveBeenCalledWith(
			expect.objectContaining({
				warpApiRoute: { ifname: 'wg0', dns: ['9.9.9.9'] },
			}),
		);

		// Неполный маршрут блокирует сохранение и мутации до отправки запроса.
		h.saveConfig.mockClear();
		h.setWarpLicense.mockClear();
		await setValue('warp-dns', '');
		await fireEvent.click(saveBtn);
		await flush();
		expect(h.saveConfig).not.toHaveBeenCalled();
		await setValue('warp-license', 'KEY-BLOCKED');
		await fireEvent.click(button(m.m_freevpn_warp_action_license(), warp));
		await flush();
		expect(h.setWarpLicense).not.toHaveBeenCalled();
	});

	it('disables license submit for legacy unknown token origin', async () => {
		h.getState.mockResolvedValue(
			emptyState({ account: warpAccount({ tokenOrigin: 'unknown', hasToken: true }) }),
		);
		render(Page);
		await flush();
		const warp = provider('warp');
		expect(button(m.m_freevpn_warp_action_license(), warp)).toBeDisabled();
		expect(within(warp).getByText(m.m_freevpn_warp_origin_unknown_warn())).toBeInTheDocument();
	});
});

describe('freevpn page WARP tunnel controls', () => {
	it('validates and creates a WARP tunnel, showing warnings', async () => {
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		h.applyTunnel.mockResolvedValueOnce({
			tunnelId: 't-new',
			name: 'WARP LED',
			endpoint: '198.51.100.10:2408',
			profileId: '',
			accountReused: false,
			warnings: ['device_limit'],
		});
		render(Page);
		await flush();
		const tunnels = provider('warp-tunnels');
		await fireEvent.click(button(m.m_freevpn_action_create_tunnel(), tunnels));
		await flush();
		expect(within(tunnels).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_endpoint_required(),
		);
		expect(h.applyTunnel).not.toHaveBeenCalled();

		await setValue('warp-create-endpoint', '198.51.100.10:2408');
		await setValue('warp-create-name', 'WARP');
		await selectValue('warp-create-mode', 'native');
		await selectValue('warp-create-protocol', 'awg');
		await setValue('warp-create-address', '172.16.0.9/32');
		await setValue('warp-create-colo', ' led ');
		await toggle('warp-create-autopilot');
		await toggle('warp-create-reuse');
		await fireEvent.click(button(m.m_freevpn_action_create_tunnel(), tunnels));
		await flush();

		expect(h.applyTunnel).toHaveBeenCalledWith({
			action: 'create',
			provider: 'warp',
			endpoint: '198.51.100.10:2408',
			mode: 'native',
			protocol: 'awg',
			colo: 'LED',
			name: 'WARP',
			addressV4: '172.16.0.9',
			enableAutopilot: true,
			reuseAccount: true,
		});
		expect(
			within(tunnels).getByText(m.m_freevpn_apply_success_create({ name: 'WARP LED' })),
		).toBeInTheDocument();
		expect(
			within(tunnels).getByText(m.m_freevpn_apply_warning_license({ reason: 'device_limit' })),
		).toBeInTheDocument();
		expect(h.getState).toHaveBeenCalledTimes(2);
		expect(h.getTargets).toHaveBeenCalledTimes(2);

		h.applyTunnel.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.no_account', 'raw-account-detail', 409),
		);
		await fireEvent.click(button(m.m_freevpn_action_create_tunnel(), tunnels));
		await flush();
		expect(within(tunnels).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_no_account());
		expect(screen.queryByText('raw-account-detail')).toBeNull();
	});

	it('disables WARP create without account and shows hint', async () => {
		render(Page);
		await flush();
		const tunnels = provider('warp-tunnels');
		expect(button(m.m_freevpn_action_create_tunnel(), tunnels)).toBeDisabled();
		expect(within(tunnels).getByText(m.m_freevpn_no_warp_account_hint())).toBeInTheDocument();
	});

	it('swaps an owned WARP tunnel and sends the chosen obfuscation source', async () => {
		const owned = target();
		const external = target({
			id: 't-ext',
			name: 'External',
			protected: true,
			protectReason: 'external',
		});
		const proton = target({
			mode: 'native',
			id: 't-proton',
			name: 'ProtonVPN',
			isWarp: false,
			isProton: true,
			endpoint: '198.51.100.2:51820',
		});
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		h.getTargets.mockResolvedValue(
			emptyTargets({
				targets: [owned, external, proton],
				obfuscationSources: [
					{
						id: 't-warp',
						name: 'WARP',
						iface: 'OpkgTun0',
						mode: 'kernel',
						running: true,
						isWarp: true,
						awg: { ...defaultAwgParams(), jc: 7 },
					},
				],
			}),
		);
		render(Page);
		await flush();
		const tunnels = provider('warp-tunnels');
		const table = within(tunnels).getByRole('table');
		expect(within(table).getByText(/External/)).toBeInTheDocument();
		const targetSelect = field('warp-swap-target') as HTMLSelectElement;
		expect(
			within(targetSelect).getByText(
				`${owned.name} (${m.m_freevpn_tunnels_mode_kernel()})`,
			),
		).toBeInTheDocument();
		const swapBtn = button(m.m_freevpn_action_swap_tunnel(), tunnels);
		expect(swapBtn).toBeDisabled();
		const options = within(targetSelect).getAllByRole('option');
		expect(options.map((o) => (o as HTMLOptionElement).value)).toContain('kernel:t-warp');
		expect(options.map((o) => (o as HTMLOptionElement).value)).not.toContain('kernel:t-ext');
		await selectValue('warp-swap-target', 'kernel:t-warp');
		await flush();
		expect(swapBtn).not.toBeDisabled();
		expect((field('warp-swap-endpoint') as HTMLInputElement).value).toBe(owned.endpoint);
		await setValue('warp-swap-endpoint', '198.51.100.20:2408');
		await setValue('warp-swap-colo', 'KJA');
		await selectValue('warp-swap-protocol', 'awg');
		await selectValue('warp-swap-obf', 'kernel:t-warp');
		await fireEvent.click(button(m.m_freevpn_action_swap_tunnel(), tunnels));
		await flush();

		expect(h.applyTunnel).toHaveBeenCalledWith({
			action: 'swap',
			provider: 'warp',
			endpoint: '198.51.100.20:2408',
			mode: 'kernel',
			targetId: 't-warp',
			protocol: 'awg',
			colo: 'KJA',
			awg: { ...defaultAwgParams(), jc: 7 },
		});
	});

	it('exports .conf only on click and keeps the secret out of DOM and storage', async () => {
		const createObjectURL = vi.fn(() => 'blob:test');
		const revokeObjectURL = vi.fn();
		Object.defineProperty(URL, 'createObjectURL', { configurable: true, value: createObjectURL });
		Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: revokeObjectURL });
		const click = vi
			.spyOn(HTMLAnchorElement.prototype, 'click')
			.mockImplementation(() => {});
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		render(Page);
		await flush();
		const tunnels = provider('warp-tunnels');
		expect(h.exportWarpConf).not.toHaveBeenCalled();
		await setValue('warp-export-endpoint', '198.51.100.10:2408');
		await setValue('warp-export-colo', ' led ');
		await selectValue('warp-export-protocol', 'awg');
		await fireEvent.click(button(m.m_freevpn_warp_action_export(), tunnels));
		await flush();
		expect(h.exportWarpConf).toHaveBeenCalledWith({
			endpoint: '198.51.100.10:2408',
			protocol: 'awg',
			colo: 'LED',
		});
		expect(createObjectURL).toHaveBeenCalledTimes(1);
		expect(click).toHaveBeenCalledTimes(1);
		expect(revokeObjectURL).toHaveBeenCalledWith('blob:test');
		expect(
			within(tunnels).getByText(m.m_freevpn_warp_export_done({ name: 'warp.conf' })),
		).toBeInTheDocument();
		expect(document.body.textContent ?? '').not.toContain('TOP-SECRET');
		expect(window.localStorage.length).toBe(0);
		expect(window.sessionStorage.length).toBe(0);

		h.exportWarpConf.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.no_account', 'raw-export-secret', 409),
		);
		await fireEvent.click(button(m.m_freevpn_warp_action_export(), tunnels));
		await flush();
		expect(within(tunnels).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_no_account());
		expect(screen.queryByText('raw-export-secret')).toBeNull();
	});
});

describe('freevpn page Proton account and servers', () => {
	it('creates a ProtonVPN tunnel from a server row and validates errors', async () => {
		const servers = [
			protonServer(),
			protonServer({ name: 'JP-1', country: 'JP', city: 'Tokyo', endpoint: '198.51.100.2:51820' }),
		];
		h.getState.mockResolvedValue(
			emptyState({ proton: protonAccount({ servers, hasSession: true }) }),
		);
		render(Page);
		await flush();
		const serversSection = provider('proton-servers');
		expect(within(serversSection).getByText('NL-1')).toBeInTheDocument();
		expect(within(serversSection).getByText('JP-1')).toBeInTheDocument();
		const row = serversSection.querySelector<HTMLElement>(
			'[data-proton-server="198.51.100.1:51820"]',
		);
		if (row === null) throw new Error('server row not found');
		await fireEvent.click(button(m.m_freevpn_proton_action_create(), row));
		await flush();
		expect(h.applyTunnel).toHaveBeenCalledWith({
			action: 'create',
			provider: 'proton',
			endpoint: '198.51.100.1:51820',
			mode: 'native',
			enableAutopilot: true,
		});
		expect(
			within(serversSection).getByText(m.m_freevpn_apply_success_create({ name: 'WARP LED' })),
		).toBeInTheDocument();

		h.applyTunnel.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.key_in_use', 'raw-proton-key', 409),
		);
		await fireEvent.click(button(m.m_freevpn_proton_action_create(), row));
		await flush();
		expect(within(serversSection).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_err_key_in_use(),
		);
		expect(screen.queryByText('raw-proton-key')).toBeNull();
	});

	it('switches the existing ProtonVPN tunnel and marks the current server', async () => {
		const servers = [
			protonServer(),
			protonServer({ name: 'JP-1', country: 'JP', endpoint: '198.51.100.2:51820' }),
		];
		const tunnel = target({
			mode: 'kernel',
			id: 't-proton',
			name: 'ProtonVPN',
			endpoint: '198.51.100.1:51820',
			isWarp: false,
			isProton: true,
		});
		h.getState.mockResolvedValue(
			emptyState({ proton: protonAccount({ servers }), ownedCount: 1 }),
		);
		h.getTargets.mockResolvedValue(emptyTargets({ targets: [tunnel] }));
		render(Page);
		await flush();
		const serversSection = provider('proton-servers');
		expect(
			within(serversSection).getByText(
				m.m_freevpn_proton_tunnel_exists({ name: 'ProtonVPN' }),
			),
		).toBeInTheDocument();
		const currentRow = serversSection.querySelector<HTMLElement>(
			'[data-proton-server="198.51.100.1:51820"]',
		);
		const otherRow = serversSection.querySelector<HTMLElement>(
			'[data-proton-server="198.51.100.2:51820"]',
		);
		if (currentRow === null || otherRow === null) throw new Error('rows not found');
		expect(button(m.m_freevpn_proton_current(), currentRow)).toBeDisabled();
		expect(within(serversSection).queryByLabelText(m.m_freevpn_field_mode())).toBeNull();
		await fireEvent.click(button(m.m_freevpn_proton_action_switch(), otherRow));
		await flush();
		expect(h.applyTunnel).toHaveBeenCalledWith({
			action: 'swap',
			provider: 'proton',
			endpoint: '198.51.100.2:51820',
			mode: 'kernel',
			targetId: 't-proton',
			enableAutopilot: false,
		});
		expect(
			within(serversSection).getByText(m.m_freevpn_apply_success_swap({ name: 'WARP LED' })),
		).toBeInTheDocument();
	});

	it('confirms ProtonVPN account deletion and clears import after success', async () => {
		h.getState.mockResolvedValue(emptyState({ proton: protonAccount() }));
		render(Page);
		await flush();
		const acc = provider('proton-account');
		await fireEvent.click(button(m.m_freevpn_proton_acc_action_delete(), acc));
		const dialog = within(acc).getByRole('alertdialog');
		expect(within(dialog).getByText(m.m_freevpn_proton_confirm_delete_title())).toBeInTheDocument();
		expect(button(m.m_freevpn_action_delete(), dialog)).toBeEnabled();
		expect(h.deleteProton).not.toHaveBeenCalled();
		await fireEvent.click(button(m.m_freevpn_action_cancel(), dialog));
		expect(within(acc).queryByRole('alertdialog')).toBeNull();

		await fireEvent.click(button(m.m_freevpn_proton_acc_action_delete(), acc));
		await fireEvent.click(
			button(m.m_freevpn_action_delete(), within(acc).getByRole('alertdialog')),
		);
		await flush();
		expect(h.deleteProton).toHaveBeenCalledTimes(1);

		h.deleteProton.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.key_in_use', 'raw-delete-detail', 409),
		);
		await fireEvent.click(button(m.m_freevpn_proton_acc_action_delete(), acc));
		await fireEvent.click(
			button(m.m_freevpn_action_delete(), within(acc).getByRole('alertdialog')),
		);
		await flush();
		expect(within(acc).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_key_in_use());
		expect(screen.queryByText('raw-delete-detail')).toBeNull();
	});

	it('connects ProtonVPN through the official API without third-party consent and clears the imported config', async () => {
		render(Page);
		await flush();
		const acc = provider('proton-account');
		expect(
			within(acc).getByText(m.m_freevpn_proton_acc_official_note()),
		).toBeInTheDocument();
		expect(acc.querySelector('[data-field="proton-consent"]')).toBeNull();
		expect(button(m.m_freevpn_proton_acc_action_connect(), acc)).not.toBeDisabled();
		await setValue('proton-import', '[Interface]\nPrivateKey = proton-secret');
		await fireEvent.click(button(m.m_freevpn_proton_acc_action_import(), acc));
		await flush();
		expect(h.importProton).toHaveBeenCalledWith('[Interface]\nPrivateKey = proton-secret');
		expect((field('proton-import') as HTMLTextAreaElement).value).toBe('');

		await fireEvent.click(button(m.m_freevpn_proton_acc_action_connect(), acc));
		await flush();
		expect(h.connectProton).toHaveBeenCalledTimes(1);
		expect(h.connectProton).toHaveBeenCalledWith();
	});

	it('requires Proton interface and DNS together and passes both on connect/refresh', async () => {
		h.getState.mockResolvedValue(emptyState({ proton: protonAccount() }));
		render(Page);
		await flush();
		const acc = provider('proton-account');

		await setValue('proton-ifname', 'opkgtun0');
		await fireEvent.click(button(m.m_freevpn_proton_acc_action_connect(), acc));
		await flush();
		expect(within(acc).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_proton_route_pair_required(),
		);
		expect(h.connectProton).not.toHaveBeenCalled();

		await setValue('proton-dns', 'not-an-ip');
		await fireEvent.click(button(m.m_freevpn_proton_acc_action_refresh(), acc));
		await flush();
		expect(within(acc).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_proton_dns_invalid(),
		);
		expect(h.refreshProton).not.toHaveBeenCalled();

		await setValue('proton-dns', '1.1.1.1, 2606:4700:4700::1111');
		await fireEvent.click(button(m.m_freevpn_proton_acc_action_connect(), acc));
		await flush();
		expect(h.connectProton).toHaveBeenCalledWith({
			ifname: 'opkgtun0',
			dns: ['1.1.1.1', '2606:4700:4700::1111'],
		});

		await fireEvent.click(button(m.m_freevpn_proton_acc_action_refresh(), acc));
		await flush();
		expect(h.refreshProton).toHaveBeenCalledWith({
			ifname: 'opkgtun0',
			dns: ['1.1.1.1', '2606:4700:4700::1111'],
		});
	});
});

describe('freevpn page AWG config and autopilot profiles', () => {
	it('saves AWG settings, validates them and preserves an unsaved draft on reload', async () => {
		h.getState.mockResolvedValue(emptyState({ account: warpAccount() }));
		render(Page);
		await flush();
		const section = dataSection('config');
		const save = button(m.m_freevpn_config_save(), section);
		expect(save).toBeDisabled();

		await setValue('awg-jc', '8');
		expect(save).not.toBeDisabled();
		await fireEvent.click(save);
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(1);
		const saved = h.saveConfig.mock.calls[0][0] as { awg: { jc: number }; profiles: unknown[] };
		expect(saved.awg.jc).toBe(8);
		expect(saved.profiles).toEqual([]);
		expect(within(section).getByText(m.m_freevpn_config_saved())).toBeInTheDocument();
		expect(save).toBeDisabled();

		await setValue('awg-jc', '999');
		await fireEvent.click(save);
		await flush();
		expect(within(section).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_awg_jc_invalid(),
		);
		expect(h.saveConfig).toHaveBeenCalledTimes(1);

		await setValue('awg-jc', '12');
		h.getState.mockResolvedValue(
			emptyState({
				account: warpAccount(),
				config: { ...defaultConfig(), awg: { ...defaultAwgParams(), jc: 7 } },
			}),
		);
		h.invalidate!('changed');
		await flush();
		expect(h.getState).toHaveBeenCalledTimes(2);
		expect((field('awg-jc') as HTMLInputElement).value).toBe('12');

		await fireEvent.click(save);
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(2);
		expect((h.saveConfig.mock.calls[1][0] as { awg: { jc: number } }).awg.jc).toBe(12);
	});

	it('validates AWG signature and content padding fields', async () => {
		h.getState.mockResolvedValue(emptyState());
		render(Page);
		await flush();
		const section = dataSection('config');
		const save = button(m.m_freevpn_config_save(), section);
		await setValue('awg-content-padding', '20-10');
		await fireEvent.click(save);
		await flush();
		expect(within(section).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_awg_content_padding_invalid(),
		);
		await setValue('awg-content-padding', '');
		await selectValue('awg-signature-profile', 'custom');
		await fireEvent.click(save);
		await flush();
		expect(within(section).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_awg_signature_invalid(),
		);
		await selectValue('awg-signature-profile', 'dns');
		await selectValue('awg-host-preset', 'custom');
		await setValue('awg-domain', 'bad domain');
		await fireEvent.click(save);
		await flush();
		expect(h.saveConfig).not.toHaveBeenCalled();
		expect(within(section).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_validation_awg_signature_invalid(),
		);
	});

	it('adds, toggles, edits, changes mode and deletes autopilot profiles', async () => {
		const owned = target();
		const proton = target({
			mode: 'native',
			id: 't-proton',
			name: 'ProtonVPN',
			isWarp: false,
			isProton: true,
			endpoint: '198.51.100.2:51820',
		});
		h.getState.mockResolvedValue(emptyState({ account: warpAccount(), ownedCount: 1 }));
		h.getTargets.mockResolvedValue(emptyTargets({ targets: [owned, proton] }));
		render(Page);
		await flush();
		const section = dataSection('config');

		await fireEvent.click(button(m.m_freevpn_profiles_add(), section));
		await setValue('profile-name', ' Main ');
		await selectValue('profile-target', 'kernel:t-warp');
		await toggle('profile-enabled');
		h.saveConfig.mockImplementationOnce(async (cfg: unknown) => {
			const c = cfg as FreevpnState['config'];
			return {
				...c,
				profiles: c.profiles.map((p) => (p.id ? p : { ...p, id: 'gen-0' })),
			};
		});
		await fireEvent.click(button(m.m_freevpn_profiles_save(), section));
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(1);
		const first = h.saveConfig.mock.calls[0][0] as FreevpnState['config'];
		expect(first.profiles).toHaveLength(1);
		expect(first.profiles[0]).toMatchObject({
			id: '',
			name: 'Main',
			enabled: true,
			targetMode: 'kernel',
			targetId: 't-warp',
			provider: 'warp',
		});
		expect(within(section).getByText(m.m_freevpn_profiles_saved())).toBeInTheDocument();
		const profileRow = (): HTMLElement => {
			const row = section.querySelector<HTMLElement>('[data-profile="gen-0"]');
			if (row === null) throw new Error('profile row not found');
			return row;
		};
		expect(within(profileRow()).getByText('Main')).toBeInTheDocument();

		const checkbox = profileRow().querySelector<HTMLInputElement>('input[type="checkbox"]');
		if (checkbox === null) throw new Error('profile checkbox not found');
		await fireEvent.click(checkbox);
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(2);
		expect((h.saveConfig.mock.calls[1][0] as FreevpnState['config']).profiles[0].enabled).toBe(
			false,
		);

		await fireEvent.click(
			within(section).getByRole('radio', { name: m.m_freevpn_profiles_mode_multi() }),
		);
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(3);
		expect((h.saveConfig.mock.calls[2][0] as FreevpnState['config']).profileMode).toBe('multi');

		await fireEvent.click(field('profile-auto-rename'));
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(4);
		expect((h.saveConfig.mock.calls[3][0] as FreevpnState['config']).autoRename).toBe(false);

		await fireEvent.click(button(m.m_freevpn_profiles_edit(), profileRow()));
		await setValue('profile-name', 'Updated');
		await fireEvent.click(button(m.m_freevpn_profiles_save(), section));
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(5);
		expect(
			(h.saveConfig.mock.calls[4][0] as FreevpnState['config']).profiles[0].name,
		).toBe('Updated');

		h.saveConfig.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.not_owned', 'raw-profile-secret', 403),
		);
		await fireEvent.click(button(m.m_freevpn_profiles_delete(), profileRow()));
		const dialog = within(section).getByRole('alertdialog');
		expect(within(dialog).getByText(m.m_freevpn_profiles_confirm_delete_title())).toBeInTheDocument();
		expect(button(m.m_freevpn_action_delete(), dialog)).toBeEnabled();
		await fireEvent.click(button(m.m_freevpn_action_delete(), dialog));
		await flush();
		expect(within(section).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_not_owned());
		expect(screen.queryByText('raw-profile-secret')).toBeNull();
		expect(within(section).getByRole('alertdialog')).toBeInTheDocument();

		await fireEvent.click(button(m.m_freevpn_action_delete(), within(section).getByRole('alertdialog')));
		await flush();
		expect(h.saveConfig).toHaveBeenCalledTimes(7);
		expect((h.saveConfig.mock.calls[6][0] as FreevpnState['config']).profiles).toEqual([]);
		expect(section.querySelector('[data-profile="gen-0"]')).toBeNull();
	});

	it('keeps delete disabled when no profile target exists and maps save errors', async () => {
		h.getState.mockResolvedValue(emptyState());
		render(Page);
		await flush();
		const section = dataSection('config');
		expect(button(m.m_freevpn_profiles_add(), section)).toBeDisabled();
		expect(within(section).getByText(m.m_freevpn_profiles_no_targets())).toBeInTheDocument();

		await setValue('awg-jc', '9');
		h.saveConfig.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.invalid_input', 'raw-awg-secret', 400),
		);
		await fireEvent.click(button(m.m_freevpn_config_save(), section));
		await flush();
		expect(within(section).getByRole('alert')).toHaveTextContent(
			m.m_freevpn_err_invalid_input(),
		);
		expect(screen.queryByText('raw-awg-secret')).toBeNull();
	});
});

describe('freevpn page history and statistics', () => {
	it('renders history and statistics and clears both with confirmation', async () => {
		const history = [Object.assign(event(), { error: 'LEAK-HISTORY' })];
		const statsMap = { p1: stats() };
		h.getState.mockResolvedValue(emptyState({ history, stats: statsMap }));
		render(Page);
		await flush();
		const historySection = dataSection('history');
		expect(within(historySection).getByText('Main')).toBeInTheDocument();
		expect(historySection.textContent ?? '').toContain('198.51.100.1:2408');
		expect(historySection.textContent ?? '').toContain(m.m_freevpn_history_reason_manual());
		expect(historySection.textContent ?? '').not.toContain('LEAK-HISTORY');

		await fireEvent.click(button(m.m_freevpn_history_clear(), historySection));
		const historyDialog = within(historySection).getByRole('alertdialog');
		expect(within(historyDialog).getByText(m.m_freevpn_history_confirm_title())).toBeInTheDocument();
		expect(within(historyDialog).getByText(m.m_freevpn_history_confirm_text())).toBeInTheDocument();
		expect(button(m.m_freevpn_history_confirm_clear_action(), historyDialog)).toBeEnabled();
		expect(within(historyDialog).queryByRole('button', { name: m.m_freevpn_action_delete() })).toBeNull();
		expect(h.clearHistory).not.toHaveBeenCalled();
		h.getState.mockResolvedValue(emptyState({ stats: statsMap }));
		await fireEvent.click(button(m.m_freevpn_history_confirm_clear_action(), historyDialog));
		await flush();
		expect(h.clearHistory).toHaveBeenCalledTimes(1);
		expect(within(historySection).getByText(m.m_freevpn_history_cleared())).toBeInTheDocument();
		expect(within(historySection).getByText(m.m_freevpn_history_empty())).toBeInTheDocument();

		const statsSection = dataSection('stats');
		expect(statsSection.textContent ?? '').toContain('9/10');
		expect(statsSection.textContent ?? '').toContain('2/1');
		await fireEvent.click(button(m.m_freevpn_stats_reset(), statsSection));
		const statsDialog = within(statsSection).getByRole('alertdialog');
		expect(within(statsDialog).getByText(m.m_freevpn_stats_confirm_reset_title())).toBeInTheDocument();
		expect(within(statsDialog).getByText(m.m_freevpn_stats_confirm_reset_text())).toBeInTheDocument();
		expect(button(m.m_freevpn_stats_confirm_reset_action(), statsDialog)).toBeEnabled();
		expect(within(statsDialog).queryByRole('button', { name: m.m_freevpn_action_delete() })).toBeNull();
		expect(h.resetStats).not.toHaveBeenCalled();
		await fireEvent.click(button(m.m_freevpn_stats_confirm_reset_action(), statsDialog));
		await flush();
		expect(h.resetStats).toHaveBeenCalledTimes(1);
		expect(within(statsSection).getByText(m.m_freevpn_stats_reset_done())).toBeInTheDocument();
	});

	it('maps history and statistics errors without showing raw text', async () => {
		h.getState.mockResolvedValue(emptyState({ history: [event()], stats: { p1: stats() } }));
		render(Page);
		await flush();
		const historySection = dataSection('history');
		h.clearHistory.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.storage_error', 'raw-history-secret', 500),
		);
		await fireEvent.click(button(m.m_freevpn_history_clear(), historySection));
		await fireEvent.click(
			button(m.m_freevpn_history_confirm_clear_action(), within(historySection).getByRole('alertdialog')),
		);
		await flush();
		expect(within(historySection).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_server());
		expect(screen.queryByText('raw-history-secret')).toBeNull();

		const statsSection = dataSection('stats');
		h.resetStats.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.storage_error', 'raw-stats-secret', 500),
		);
		await fireEvent.click(button(m.m_freevpn_stats_reset(), statsSection));
		await fireEvent.click(
			button(m.m_freevpn_stats_confirm_reset_action(), within(statsSection).getByRole('alertdialog')),
		);
		await flush();
		expect(within(statsSection).getByRole('alert')).toHaveTextContent(m.m_freevpn_err_server());
		expect(screen.queryByText('raw-stats-secret')).toBeNull();
	});
});

describe('freevpn page scanner and find-junk controls', () => {
	function scannerPart(name: string): HTMLElement {
		const el = document.querySelector<HTMLElement>(`[data-scanner-part="${name}"]`);
		if (el === null) throw new Error(`scanner part ${name} not found`);
		return el;
	}

	it('disables scanner controls without binary or WARP account and shows hints', async () => {
		h.getState.mockResolvedValue(emptyState({ account: null, scannerAvailable: false }));
		render(Page);
		await flush();
		const scanner = provider('scanner');
		expect(
			within(scanner).getByText(m.m_freevpn_scanner_unavailable_hint()),
		).toBeInTheDocument();
		expect(within(scanner).getByText(m.m_freevpn_scanner_need_account())).toBeInTheDocument();
		expect(button(m.m_freevpn_scanner_action_start(), scanner)).toBeDisabled();
		expect(button(m.m_freevpn_junk_action_start(), scanner)).toBeDisabled();
		expect(h.startScan).not.toHaveBeenCalled();
		expect(h.startFindJunk).not.toHaveBeenCalled();
	});

	it('validates, starts and stops a WARP scan with canonical payload', async () => {
		h.getState.mockResolvedValue(
			emptyState({ account: warpAccount(), scannerAvailable: true }),
		);
		h.startScan.mockResolvedValueOnce(
			scanStatus({
				runId: 3,
				running: true,
				owner: 'manual',
				startedAtUnix: 1700000000,
			}),
		);
		render(Page);
		await flush();
		const scanner = provider('scanner');
		const scanPart = scannerPart('scan');

		await setValue('scan-max-hits', '0');
		await fireEvent.click(button(m.m_freevpn_scanner_action_start(), scanPart));
		await flush();
		expect(scanPart.querySelector('[data-scan-error]')?.textContent).toBe(
			m.m_freevpn_validation_scan_max_hits_invalid(),
		);
		expect(h.startScan).not.toHaveBeenCalled();

		await setValue('scan-max-hits', '5');
		await setValue('scan-max-candidates', '120');
		await setValue('scan-timeout-ms', '2000');
		await setValue('scan-endpoints', '198.51.100.1:2408\n198.51.100.2:2408');
		await setValue('scan-ifname', 'eth0');
		await selectValue('scan-protocol', 'wg');
		await setValue('scan-exclude-colos', ' dme ');
		await setValue('scan-allowed-countries', 'nl');
		await setValue('scan-max-rtt', '250');
		await setValue('scan-ports', '2408');
		await toggle('scan-require-telegram');
		await fireEvent.click(button(m.m_freevpn_scanner_action_start(), scanPart));
		await flush();
		expect(h.startScan).toHaveBeenCalledWith({
			filters: {
				protocol: 'wg',
				excludeColos: ['DME'],
				allowedCountries: ['NL'],
				maxRttMs: 250,
				requireTelegram: true,
				maxCandidates: 0,
				ports: [2408],
				adaptive: false,
				searchSeconds: 0,
			},
			maxHits: 5,
			maxCandidates: 120,
			timeoutMs: 2000,
			endpoints: ['198.51.100.1:2408', '198.51.100.2:2408'],
			ifname: 'eth0',
		});
		expect(within(scanPart).getByText(m.m_freevpn_scanner_started())).toBeInTheDocument();
		expect(within(scanPart).getByText(m.m_freevpn_scanner_running())).toBeInTheDocument();
		const stopBtn = scanPart.querySelector<HTMLButtonElement>('[data-action="scan-stop"]');
		if (stopBtn === null) throw new Error('scan stop button not found');
		expect(stopBtn).toBeEnabled();
		expect(button(m.m_freevpn_scanner_action_start(), scanPart)).toBeDisabled();

		h.getState.mockResolvedValue(
			emptyState({
				account: warpAccount(),
				scannerAvailable: true,
				scanner: scanStatus({ runId: 3, running: false, aborted: true }),
			}),
		);
		await fireEvent.click(stopBtn);
		await flush();
		expect(h.stopScan).toHaveBeenCalledTimes(1);
		expect(within(scanPart).getByText(m.m_freevpn_scanner_stop_done())).toBeInTheDocument();
		expect(within(scanPart).getByText(m.m_freevpn_scanner_aborted())).toBeInTheDocument();
		expect(scanPart.querySelector('[data-action="scan-stop"]')).toBeNull();
	});

	it('maps scanner start errors and bounds status results and errors', async () => {
		h.getState.mockResolvedValue(
			emptyState({ account: warpAccount(), scannerAvailable: true }),
		);
		h.startScan.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.scanner_unavailable', 'raw-scan-secret', 503),
		);
		render(Page);
		await flush();
		const scanner = provider('scanner');
		const scanPart = scannerPart('scan');
		await fireEvent.click(button(m.m_freevpn_scanner_action_start(), scanPart));
		await flush();
		expect(scanPart.querySelector('[data-scan-error]')?.textContent).toBe(
			m.m_freevpn_err_scanner_unavailable(),
		);
		expect(screen.queryByText('raw-scan-secret')).toBeNull();

		h.getState.mockResolvedValue(
			emptyState({
				account: warpAccount(),
				scannerAvailable: true,
				scanner: scanStatus({
					runId: 4,
					running: true,
					total: 60,
					done: 55,
					elapsedMs: 1234,
					hits: Array.from({ length: 55 }, (_, i) =>
						scanHit({
							endpoint: `198.51.100.${i + 1}:2408`,
							pingMs: 20 + i,
						}),
					),
					error: `server error\n${'z'.repeat(500)}`,
				}),
			}),
		);
		h.invalidate!('changed');
		await flush();
		const rendered = scanPart.querySelectorAll('[data-scan-hit]');
		expect(rendered).toHaveLength(50);
		expect(scanPart.querySelector('[data-scan-hit="198.51.100.1:2408"]')).not.toBeNull();
		expect(scanPart.querySelector('[data-scan-hit="198.51.100.55:2408"]')).toBeNull();
		expect(
			within(scanPart).getByText(m.m_freevpn_bounded_showing({ shown: 50, total: 55 })),
		).toBeInTheDocument();
		expect(
			within(scanPart).getByText(
				m.m_freevpn_scanner_run_progress({ done: 55, total: 60, hits: 55 }),
			),
		).toBeInTheDocument();
		expect(
			within(scanPart).getAllByText(m.m_freevpn_ms({ ms: 1234 })).length,
		).toBeGreaterThan(0);
		const errorEl = scanPart.querySelector('[data-scan-status-error]');
		if (errorEl === null) throw new Error('scan status error not found');
		expect(errorEl.textContent ?? '').not.toContain('\n');
		expect(Array.from(errorEl.textContent ?? '').length).toBeLessThanOrEqual(240);
		expect(errorEl.textContent ?? '').toContain('server error');
		expect(errorEl.textContent ?? '').not.toContain('z'.repeat(500));
		expect(scanner.textContent ?? '').not.toContain('raw-scan-secret');
	});

	it('validates, starts and stops find-junk', async () => {
		h.getState.mockResolvedValue(
			emptyState({ account: warpAccount(), scannerAvailable: true }),
		);
		h.startFindJunk.mockResolvedValueOnce(
			findJunkStatus({
				runId: 2,
				running: true,
				i1Profile: 'dns',
				hostPreset: 'cdn',
				domains: 'example.com',
				scanInterface: 'ppp0',
				attempt: 0,
				maxAttempts: 5,
				thresholdPct: 90,
			}),
		);
		render(Page);
		await flush();
		const junkPart = scannerPart('find-junk');
		await setValue('junk-max-attempts', '99');
		await fireEvent.click(button(m.m_freevpn_junk_action_start(), junkPart));
		await flush();
		expect(junkPart.querySelector('[data-junk-error]')?.textContent).toBe(
			m.m_freevpn_validation_junk_attempts_invalid(),
		);
		expect(h.startFindJunk).not.toHaveBeenCalled();

		await selectValue('junk-i1-profile', 'dns');
		await selectValue('junk-host-preset', 'cdn');
		await setValue('junk-domains', ' Example.COM ');
		await setValue('junk-max-attempts', '5');
		await setValue('junk-threshold-pct', '90');
		await setValue('junk-per-subnet', '3');
		await setValue('junk-ifname', 'ppp0');
		await toggle('junk-auto-apply');
		await fireEvent.click(button(m.m_freevpn_junk_action_start(), junkPart));
		await flush();
		expect(h.startFindJunk).toHaveBeenCalledWith({
			i1Profile: 'dns',
			hostPreset: 'cdn',
			domains: 'example.com',
			maxAttempts: 5,
			thresholdPct: 90,
			perSubnet: 3,
			ifname: 'ppp0',
			autoApply: true,
		});
		expect(within(junkPart).getByText(m.m_freevpn_junk_started())).toBeInTheDocument();
		expect(within(junkPart).getByText(m.m_freevpn_scanner_running())).toBeInTheDocument();
		expect(
			within(junkPart).getByText(
				m.m_freevpn_junk_attempt_progress({ attempt: 0, maxAttempts: 5, threshold: 90 }),
			),
		).toBeInTheDocument();
		const stopBtn = junkPart.querySelector<HTMLButtonElement>('[data-action="junk-stop"]');
		if (stopBtn === null) throw new Error('find-junk stop button not found');
		expect(stopBtn).toBeEnabled();

		h.getState.mockResolvedValue(
			emptyState({
				account: warpAccount(),
				scannerAvailable: true,
				findJunk: findJunkStatus({ runId: 2, running: false, aborted: true }),
			}),
		);
		await fireEvent.click(stopBtn);
		await flush();
		expect(h.stopFindJunk).toHaveBeenCalledTimes(1);
		expect(within(junkPart).getByText(m.m_freevpn_junk_stop_done())).toBeInTheDocument();
		expect(within(junkPart).getByText(m.m_freevpn_scanner_aborted())).toBeInTheDocument();
	});

	it('bounds find-junk attempts, keeps best visible and applies an attempt', async () => {
		const attempts = Array.from({ length: 25 }, (_, i) =>
			junkAttempt({
				attempt: i + 1,
				profile: i === 0 ? 'dns' : 'quic_initial',
				incomplete: i === 24,
				working: i === 24 ? 0 : 8,
				total: 8,
				pct: i === 24 ? 0 : 100,
			}),
		);
		const stateWith = (applied: boolean) =>
			emptyState({
				account: warpAccount(),
				scannerAvailable: true,
				findJunk: findJunkStatus({
					runId: 7,
					running: false,
					attempt: 25,
					maxAttempts: 30,
					thresholdPct: 95,
					attempts,
					best: attempts[0],
					applied,
					appliedAttempt: applied ? 1 : 0,
				}),
			});
		h.getState.mockResolvedValue(stateWith(false));
		render(Page);
		await flush();
		const junkPart = scannerPart('find-junk');
		const rows = junkPart.querySelectorAll('[data-junk-attempt]');
		expect(rows).toHaveLength(20);
		expect(junkPart.querySelector('[data-junk-attempt="1"]')).not.toBeNull();
		expect(junkPart.querySelector('[data-junk-attempt="2"]')).toBeNull();
		expect(junkPart.querySelector('[data-junk-attempt="25"]')).not.toBeNull();
		expect(
			within(junkPart).getByText(m.m_freevpn_bounded_showing({ shown: 20, total: 25 })),
		).toBeInTheDocument();
		expect(within(junkPart).getByText(m.m_freevpn_junk_best())).toBeInTheDocument();
		expect(within(junkPart).getByText(m.m_freevpn_junk_incomplete())).toBeInTheDocument();

		const firstRow = junkPart.querySelector<HTMLElement>('[data-junk-attempt="1"]');
		const lastRow = junkPart.querySelector<HTMLElement>('[data-junk-attempt="25"]');
		if (firstRow === null || lastRow === null) throw new Error('attempt rows missing');
		expect(firstRow.querySelector('[data-action="junk-apply"]')).not.toBeNull();
		expect(lastRow.querySelector('[data-action="junk-apply"]')).toBeNull();

		h.getState.mockResolvedValue(stateWith(true));
		await fireEvent.click(button(m.m_freevpn_junk_action_apply(), firstRow));
		await flush();
		expect(h.applyFindJunk).toHaveBeenCalledWith({ runId: 7, attempt: 1 });
		expect(within(junkPart).getByText(m.m_freevpn_junk_applied_notice())).toBeInTheDocument();
		expect(
			within(junkPart).getByText(m.m_freevpn_junk_applied({ attempt: 1 })),
		).toBeInTheDocument();
		const updatedFirst = junkPart.querySelector<HTMLElement>('[data-junk-attempt="1"]');
		if (updatedFirst === null) throw new Error('applied row missing');
		expect(updatedFirst.querySelector('[data-action="junk-apply"]')).toBeNull();
		expect(within(updatedFirst).getByText(m.m_freevpn_junk_action_applied())).toBeInTheDocument();
	});

	it('maps find-junk start/apply errors without raw text', async () => {
		h.getState.mockResolvedValue(
			emptyState({
				account: warpAccount(),
				scannerAvailable: true,
				findJunk: findJunkStatus({
					runId: 9,
					running: false,
					attempts: [junkAttempt({ attempt: 1 })],
				}),
			}),
		);
		h.startFindJunk.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.scanner_busy', 'raw-junk-busy', 409),
		);
		h.applyFindJunk.mockRejectedValueOnce(
			new FreevpnApiError('freevpn.run_id_mismatch', 'raw-junk-apply', 409),
		);
		render(Page);
		await flush();
		const junkPart = scannerPart('find-junk');
		await fireEvent.click(button(m.m_freevpn_junk_action_start(), junkPart));
		await flush();
		expect(junkPart.querySelector('[data-junk-error]')?.textContent).toBe(
			m.m_freevpn_err_busy(),
		);
		expect(screen.queryByText('raw-junk-busy')).toBeNull();

		const row = junkPart.querySelector<HTMLElement>('[data-junk-attempt="1"]');
		if (row === null) throw new Error('attempt row missing');
		await fireEvent.click(button(m.m_freevpn_junk_action_apply(), row));
		await flush();
		expect(junkPart.querySelector('[data-junk-error]')?.textContent).toBe(
			m.m_freevpn_err_run_id_mismatch(),
		);
		expect(screen.queryByText('raw-junk-apply')).toBeNull();
	});
});
