import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { defaultAwgParams, type FreevpnState, type FreevpnTargets } from './api';

const h = vi.hoisted(() => ({
	getState: vi.fn(),
	getTargets: vi.fn(),
	saveConfig: vi.fn(),
	listeners: new Map<string, (reason?: string) => void>(),
}));

vi.mock('./api', async (orig) => ({
	...(await orig<typeof import('./api')>()),
	getState: h.getState,
	getTargets: h.getTargets,
	saveConfig: h.saveConfig,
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

import { createFreeVpnWarpState } from './state.svelte';

function makeState(over: Partial<FreevpnState> = {}): FreevpnState {
	return {
		account: {
			id: 'acc-1',
			publicKey: 'pub-1',
			peerPublicKey: 'peer-1',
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
		},
		tunnelAccounts: [],
		config: { autoRename: true, awg: defaultAwgParams() },
		owned: [],
		pendingOps: [],
		fetchAvailable: true,
		ready: true,
		...over,
	};
}

function makeTargets(over: Partial<FreevpnTargets> = {}): FreevpnTargets {
	return { targets: [], obfuscationSources: [], usedIpv4: [], ...over };
}

describe('FreeVpnWarpState', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		h.listeners.clear();
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('subscribes to freevpn.state and tunnels invalidations without timer polling', async () => {
		const setIntervalSpy = vi.spyOn(globalThis, 'setInterval');
		h.getState.mockResolvedValue(makeState());
		h.getTargets.mockResolvedValue(makeTargets());

		const st = createFreeVpnWarpState();
		const stop = st.start();
		await Promise.resolve();
		await Promise.resolve();

		expect(setIntervalSpy).not.toHaveBeenCalled();
		expect(h.listeners.has('freevpn.state')).toBe(true);
		expect(h.listeners.has('tunnels')).toBe(true);
		expect(h.getState).toHaveBeenCalledTimes(1);
		expect(h.getTargets).toHaveBeenCalledTimes(1);

		h.listeners.get('freevpn.state')?.('account_registered');
		h.listeners.get('tunnels')?.('changed');
		await Promise.resolve();
		expect(h.getState).toHaveBeenCalledTimes(2);
		expect(h.getTargets).toHaveBeenCalledTimes(2);

		stop();
		expect(h.listeners.size).toBe(0);
	});

	it('ignores stale late responses via sequence guard', async () => {
		let resolveOld!: (v: FreevpnState) => void;
		let resolveNew!: (v: FreevpnState) => void;
		h.getState
			.mockReturnValueOnce(new Promise<FreevpnState>((r) => (resolveOld = r)))
			.mockReturnValueOnce(new Promise<FreevpnState>((r) => (resolveNew = r)));

		const st = createFreeVpnWarpState();
		const p1 = st.reload();
		const p2 = st.reload();

		resolveNew(makeState({ owned: ['t-new'] }));
		await p2;
		resolveOld(makeState({ owned: ['t-old'] }));
		await p1;

		expect(st.data?.owned).toEqual(['t-new']);
	});

	it('sends partial config patch and derives accountKeyInUseBy from tunnelAccounts', async () => {
		const base = makeState({
			tunnelAccounts: [
				{
					tunnelMode: 'kernel',
					tunnelId: 't-1',
					account: makeState().account!,
				},
			],
		});
		h.getState.mockResolvedValue(base);
		h.getTargets.mockResolvedValue(
			makeTargets({
				targets: [
					{
						mode: 'kernel',
						id: 't-1',
						name: 'WARP Primary',
						iface: 'OpkgTun1',
						endpoint: '162.159.192.1:2408',
						addressV4: '172.16.0.2',
						isWarp: true,
						owned: true,
						running: true,
						protected: false,
						protectReason: '',
					},
				],
			}),
		);
		h.saveConfig.mockResolvedValue({ autoRename: false, awg: defaultAwgParams() });

		const st = createFreeVpnWarpState();
		await st.reloadAll();
		expect(st.accountKeyInUseBy).toBe('WARP Primary');

		const ok = await st.saveConfig({ autoRename: false });
		expect(ok).toBe(true);
		expect(h.saveConfig).toHaveBeenCalledWith({ autoRename: false });
	});
});
