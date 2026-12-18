// Общий модуль «Бесплатных VPN»: загрузка, SSE, страховочный опрос, сохранение.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
import { warpFindJunkPush, warpScanPush, warpWatchPush } from '$lib/stores/warpscout';
import type { WarpConfig, WarpScoutState } from '$lib/types/warpscout';

const api = vi.hoisted(() => ({
	warpscoutState: vi.fn(),
	warpscoutTargets: vi.fn(),
	warpscoutSaveConfig: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import { SAFETY_POLL_MS, WATCHDOG_RELOAD_DELAY_MS, createFreeVpnState } from './freeVpnState.svelte';

function state(over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: null,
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
		...over,
	};
}

let visibility: DocumentVisibilityState = 'visible';
let stop: (() => void) | null = null;

async function started(initial = state()) {
	api.warpscoutState.mockResolvedValue(initial);
	api.warpscoutTargets.mockResolvedValue([]);
	const st = createFreeVpnState();
	stop = st.start();
	await vi.waitFor(() => expect(st.ws).not.toBeNull());
	return st;
}

beforeEach(() => {
	vi.clearAllMocks();
	notifications.clearAll();
	warpScanPush.set(null);
	warpFindJunkPush.set(null);
	warpWatchPush.set(null);
	visibility = 'visible';
	Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
});

afterEach(() => {
	stop?.();
	stop = null;
	vi.useRealTimers();
});

describe('FreeVpnState', () => {
	it('loads state and targets on start', async () => {
		api.warpscoutTargets.mockResolvedValue([]);
		const st = await started();
		expect(api.warpscoutState).toHaveBeenCalledTimes(1);
		expect(api.warpscoutTargets).toHaveBeenCalledTimes(1);
		expect(st.ws?.engine.available).toBe(true);
		expect(st.loadError).toBe('');
	});

	it('reports a failed load and clears it on reload', async () => {
		api.warpscoutState.mockRejectedValueOnce(new Error('boom'));
		api.warpscoutTargets.mockResolvedValue([]);
		const st = createFreeVpnState();
		stop = st.start();
		await vi.waitFor(() => expect(st.loadError).toContain('boom'));
		expect(st.ws).toBeNull();

		api.warpscoutState.mockResolvedValue(state());
		await st.reload();
		expect(st.loadError).toBe('');
		expect(st.ws).not.toBeNull();
	});

	it('applies a scan event without another state request', async () => {
		const st = await started();
		warpScanPush.set({ running: true, owner: 'manual', total: 200, done: 50, hits: [] });
		expect(st.ws?.scan.done).toBe(50);
		expect(api.warpscoutState).toHaveBeenCalledTimes(1);
	});

	it('ignores a scan event published before start', async () => {
		warpScanPush.set({ running: true, owner: 'manual', total: 10, done: 5, hits: [] });
		const st = await started();
		expect(st.ws?.scan.running).toBe(false);
	});

	it('debounces a burst of watchdog events into one reload', async () => {
		const st = await started();
		vi.useFakeTimers();
		warpWatchPush.set({ profileId: 'a', state: 'ok', fails: 0 });
		warpWatchPush.set({ profileId: 'a', state: 'swapping', fails: 0 });
		warpWatchPush.set({ profileId: 'a', state: 'ok', fails: 0 });
		await vi.advanceTimersByTimeAsync(WATCHDOG_RELOAD_DELAY_MS - 1);
		expect(api.warpscoutState).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(1);
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);
		expect(st.ws).not.toBeNull();
	});

	it('ignores watchdog events while the browser tab is hidden', async () => {
		await started();
		vi.useFakeTimers();
		visibility = 'hidden';
		warpWatchPush.set({ profileId: 'a', state: 'ok', fails: 0 });
		await vi.advanceTimersByTimeAsync(WATCHDOG_RELOAD_DELAY_MS * 2);
		expect(api.warpscoutState).toHaveBeenCalledTimes(1);
	});

	it('polls every 30 s while visible, skips while hidden, reloads on return', async () => {
		vi.useFakeTimers();
		await started();
		await vi.advanceTimersByTimeAsync(SAFETY_POLL_MS);
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);

		visibility = 'hidden';
		await vi.advanceTimersByTimeAsync(SAFETY_POLL_MS);
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);

		visibility = 'visible';
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.advanceTimersByTimeAsync(0);
		expect(api.warpscoutState).toHaveBeenCalledTimes(3);
	});

	it('stops polling and listening after stop', async () => {
		vi.useFakeTimers();
		const st = await started();
		stop!();
		stop = null;
		warpScanPush.set({ running: true, owner: 'manual', total: 2, done: 1, hits: [] });
		await vi.advanceTimersByTimeAsync(SAFETY_POLL_MS * 2);
		expect(api.warpscoutState).toHaveBeenCalledTimes(1);
		expect(st.ws?.scan.running).toBe(false);
	});

	it('saves the stored config plus the patch and reports the forced sections', async () => {
		const initial = state();
		const st = await started(initial);
		const seen: [WarpConfig | null, WarpConfig, string[]][] = [];
		st.onConfig = (prev, next, force) => seen.push([prev, next, force]);
		api.warpscoutSaveConfig.mockImplementation(async (cfg: WarpConfig) => cfg);

		expect(await st.saveConfig({ scanInterface: 'nwg1' })).toBe(true);
		const sent = api.warpscoutSaveConfig.mock.calls[0][0] as WarpConfig;
		expect(sent).toEqual({ ...initial.config, scanInterface: 'nwg1' });
		// Ответ сохранения принят до перечитывания; маршрут черновик не трогает.
		expect(seen[0][1].scanInterface).toBe('nwg1');
		expect(seen[0][2]).toEqual([]);
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);
		expect(st.saving).toBe(false);

		const awg = { signatureProfile: 'dns', jc: 5, jmin: 20, jmax: 60 };
		expect(await st.saveConfig({ awg })).toBe(true);
		const forced = seen.filter(([, , f]) => f.length > 0);
		expect(forced.at(-1)?.[2]).toEqual(['awg']);
	});

	it('toasts a failed save and returns false', async () => {
		const st = await started();
		api.warpscoutSaveConfig.mockRejectedValue(new Error('denied'));
		expect(await st.saveConfig({ autoRename: false })).toBe(false);
		expect(get(notifications).some((n) => n.type === 'error' && n.message.includes('denied'))).toBe(true);
		expect(st.ws?.config.autoRename).toBeUndefined();
	});
});
