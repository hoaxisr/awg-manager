import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';

const h = vi.hoisted(() => ({
	getStatus: vi.fn(),
	getState: vi.fn(),
	getTargets: vi.fn(),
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
import { FreevpnApiError, FREEVPN_STATUS_RESOURCE, defaultConfig } from '$lib/modules/freevpn';
import Page from './+page.svelte';

type Status = { module: string; ready: boolean };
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
	for (let i = 0; i < 16; i++) {
		await Promise.resolve();
		await tick();
	}
}

function button(name: string, root: HTMLElement = document.body): HTMLElement {
	return within(root).getByRole('button', { name });
}

const refreshBtn = () => screen.getByRole('button', { name: m.m_freevpn_refresh() });

async function mountLoaded(status: Status) {
	const d = deferred<Status>();
	h.getStatus.mockReturnValueOnce(d.promise);
	render(Page);
	d.resolve(status);
	await flush();
}

beforeEach(() => {
	h.getStatus.mockReset();
	h.getState.mockReset();
	h.getTargets.mockReset();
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
	h.getState.mockResolvedValue({
		account: null,
		proton: null,
		ownedCount: 0,
		pendingOpsCount: 0,
		config: defaultConfig(),
		history: [],
		stats: {},
		scannerAvailable: false,
		fetchAvailable: true,
		ready: true,
	});
	h.getTargets.mockResolvedValue({ targets: [], obfuscationSources: [] });
});

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

describe('freevpn page status', () => {
	it('shows loading, then module and readiness, without extra response fields', async () => {
		const d = deferred<Status>();
		h.getStatus.mockReturnValueOnce(d.promise);
		render(Page);
		await flush();
		expect(screen.getByText(m.m_freevpn_loading())).toBeInTheDocument();
		expect(refreshBtn()).toBeDisabled();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(h.resource).toBe(FREEVPN_STATUS_RESOURCE);

		const body = Object.assign({ module: 'freevpn', ready: false }, { secret: 'top-secret' });
		d.resolve(body);
		await flush();
		expect(screen.queryByText(m.m_freevpn_loading())).toBeNull();
		expect(screen.getByText(m.m_freevpn_status_module())).toBeInTheDocument();
		expect(screen.getByText('freevpn')).toBeInTheDocument();
		expect(screen.getByText(m.m_freevpn_status_ready())).toBeInTheDocument();
		expect(screen.getByText(m.m_freevpn_ready_no())).toBeInTheDocument();
		expect(screen.queryByText('top-secret')).toBeNull();
		expect(refreshBtn()).toBeEnabled();
	});

	it('failed first load shows error and refresh retries', async () => {
		const first = deferred<Status>();
		h.getStatus.mockReturnValueOnce(first.promise);
		render(Page);
		first.reject(new Error('boom'));
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_freevpn_err_network());
		expect(screen.queryByText('boom')).toBeNull();
		expect(screen.queryByText(m.m_freevpn_loading())).toBeNull();
		expect(screen.queryByText('freevpn')).toBeNull();
		expect(refreshBtn()).toBeEnabled();

		const retry = deferred<Status>();
		h.getStatus.mockReturnValueOnce(retry.promise);
		const btn = refreshBtn();
		await fireEvent.click(btn);
		await flush();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.getByText(m.m_freevpn_loading())).toBeInTheDocument();
		expect(btn).toBeDisabled();

		retry.resolve({ module: 'freevpn', ready: true });
		await flush();
		expect(screen.getByText(m.m_freevpn_ready_yes())).toBeInTheDocument();
		expect(screen.queryByText(m.m_freevpn_loading())).toBeNull();
		expect(refreshBtn()).toBeEnabled();
	});

	it('refresh replaces status after response and keeps it while pending', async () => {
		await mountLoaded({ module: 'freevpn', ready: false });
		const next = deferred<Status>();
		h.getStatus.mockReturnValueOnce(next.promise);
		const btn = refreshBtn();
		await fireEvent.click(btn);
		await flush();
		expect(btn).toBeDisabled();
		expect(screen.queryByText(m.m_freevpn_loading())).toBeNull();
		expect(screen.getByText(m.m_freevpn_ready_no())).toBeInTheDocument();

		next.resolve({ module: 'freevpn', ready: true });
		await flush();
		expect(screen.queryByText(m.m_freevpn_ready_no())).toBeNull();
		expect(screen.getByText(m.m_freevpn_ready_yes())).toBeInTheDocument();
		expect(h.getStatus).toHaveBeenCalledTimes(2);
	});

	it('failed refresh keeps previous status and shows error', async () => {
		await mountLoaded({ module: 'freevpn', ready: true });
		h.getStatus.mockRejectedValueOnce(new FreevpnApiError('unavailable', 'core down', 503));
		await fireEvent.click(refreshBtn());
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_freevpn_err_unavailable());
		expect(screen.queryByText('core down')).toBeNull();
		expect(screen.getByText(m.m_freevpn_ready_yes())).toBeInTheDocument();
		expect(refreshBtn()).toBeEnabled();
	});

	it('invalidation refreshes and a late earlier response does not overwrite it', async () => {
		const d1 = deferred<Status>();
		h.getStatus.mockReturnValueOnce(d1.promise);
		render(Page);
		await flush();
		const d2 = deferred<Status>();
		h.getStatus.mockReturnValueOnce(d2.promise);
		h.invalidate!('changed');
		expect(h.getStatus).toHaveBeenCalledTimes(2);
		d2.resolve({ module: 'freevpn', ready: true });
		await flush();
		expect(screen.getByText(m.m_freevpn_ready_yes())).toBeInTheDocument();

		d1.resolve({ module: 'freevpn', ready: false });
		await flush();
		expect(screen.getByText(m.m_freevpn_ready_yes())).toBeInTheDocument();
		expect(screen.queryByText(m.m_freevpn_ready_no())).toBeNull();
		expect(refreshBtn()).toBeEnabled();
	});
});

describe('freevpn page WARP and Proton accounts', () => {
	it('warns on legacy unknown tokenOrigin and disables license submit', async () => {
		h.getStatus.mockResolvedValue({ module: 'freevpn', ready: true });
		h.getState.mockResolvedValue({
			account: {
				id: 'legacy-1',
				publicKey: 'pub-1',
				addressV4: '172.16.0.2',
				accountType: 'free',
				warpPlus: false,
				licenseUnverified: false,
				hasToken: true,
				imported: false,
				tokenOrigin: 'unknown',
				createdAtUnix: 1700000000,
			},
			proton: {
				source: 'free',
				publicKey: 'p-pub',
				serverCount: 3,
				certExpiresUnix: 1800000000,
				certRefreshUnix: 0,
				serversAtUnix: 0,
				hasSession: true,
				servers: [],
			},
			ownedCount: 2,
			pendingOpsCount: 0,
			config: defaultConfig(),
			history: [],
			stats: {},
			scannerAvailable: false,
			fetchAvailable: true,
			ready: true,
		});
		render(Page);
		await flush();
		const warp = document.querySelector<HTMLElement>('[data-provider="warp"]');
		if (warp === null) throw new Error('warp section not found');
		expect(within(warp).getByText(m.m_freevpn_warp_origin_unknown())).toBeInTheDocument();
		expect(within(warp).getByText(m.m_freevpn_warp_origin_unknown_warn())).toBeInTheDocument();
		expect(button(m.m_freevpn_warp_action_license(), warp)).toBeDisabled();
		expect(button(m.m_freevpn_warp_action_reissue(), warp)).toBeEnabled();

		const protonAcc = document.querySelector<HTMLElement>('[data-provider="proton-account"]');
		if (protonAcc === null) throw new Error('proton-account section not found');
		expect(within(protonAcc).getByText(m.m_freevpn_proton_acc_source_free())).toBeInTheDocument();
		expect(button(m.m_freevpn_proton_acc_action_refresh(), protonAcc)).toBeEnabled();
	});
});
