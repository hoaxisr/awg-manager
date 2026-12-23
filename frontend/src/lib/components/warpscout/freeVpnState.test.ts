// Общий модуль «Бесплатных VPN»: загрузка, SSE, страховочный опрос, сохранение.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { ApiNetworkError } from '$lib/api/clientCore';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { warpFindJunkPush, warpScanPush, warpWatchPush } from '$lib/stores/warpscout';
import type { WarpConfig, WarpJunkAttempt, WarpScoutState, WarpTunnelRef } from '$lib/types/warpscout';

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
		expect(st.loadError).toBeNull();
	});

	it('reports a failed load and clears it on reload', async () => {
		api.warpscoutState.mockRejectedValueOnce(new Error('boom'));
		api.warpscoutTargets.mockResolvedValue([]);
		const st = createFreeVpnState();
		stop = st.start();
		await vi.waitFor(() => expect(st.loadError).toEqual(new Error('boom')));
		expect(st.ws).toBeNull();

		api.warpscoutState.mockResolvedValue(state());
		await st.reload();
		expect(st.loadError).toBeNull();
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

	it('saves the stored config plus the patch and reloads', async () => {
		const initial = state();
		const st = await started(initial);
		api.warpscoutSaveConfig.mockImplementation(async (cfg: WarpConfig) => cfg);
		const saved = { ...initial.config, scanInterface: 'nwg1' };
		api.warpscoutState.mockResolvedValue({ ...initial, config: saved });

		expect(await st.saveConfig({ scanInterface: 'nwg1' })).toBe(true);
		const sent = api.warpscoutSaveConfig.mock.calls[0][0] as WarpConfig;
		expect(sent).toEqual(saved);
		expect(st.ws?.config.scanInterface).toBe('nwg1');
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);
		expect(st.saving).toBe(false);
	});

	it('reports a failed save with its reason and returns false', async () => {
		const st = await started();
		api.warpscoutSaveConfig.mockRejectedValue(new Error('нет места'));
		expect(await st.saveConfig({ autoRename: false })).toBe(false);
		const message = m.failure_action({ action: m.save_error_title(), reason: 'нет места' });
		expect(get(notifications).some((n) => n.type === 'error' && n.message === message)).toBe(true);
		expect(st.ws?.config.autoRename).toBeUndefined();
	});

	it('tells a failed tunnel list from an empty one and clears the error on reload', async () => {
		api.warpscoutState.mockResolvedValue(state());
		api.warpscoutTargets.mockRejectedValue(new Error('boom'));
		const st = createFreeVpnState();
		stop = st.start();
		expect(st.targetsUnknown).toBe(true);
		await vi.waitFor(() => expect(st.targetsError).toEqual(new Error('boom')));
		expect(st.targetsPending).toBe(false);
		expect(st.targetsUnknown).toBe(true);

		api.warpscoutTargets.mockResolvedValue([]);
		await st.reloadTargets();
		expect(st.targetsError).toBeNull();
		expect(st.targetsUnknown).toBe(false);
	});

	it('reads the tunnels again when the browser tab becomes visible', async () => {
		await started();
		const calls = api.warpscoutTargets.mock.calls.length;
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.waitFor(() => expect(api.warpscoutTargets).toHaveBeenCalledTimes(calls + 1));
	});

	/** Ответ, который придёт, когда скажет тест. */
	function late<T>(mock: { mockReturnValueOnce: (v: Promise<T>) => unknown }): (v: T) => void {
		let answer!: (v: T) => void;
		mock.mockReturnValueOnce(new Promise<T>((r) => (answer = r)));
		return answer;
	}

	it('keeps a scan event newer than the state requested before it', async () => {
		const st = await started();
		const answer = late<WarpScoutState>(api.warpscoutState);
		const reload = st.reload();
		warpScanPush.set({ running: false, owner: 'manual', total: 10, done: 10, hits: [], error: 'boom' });
		answer(state({ defaultWan: 'eth3', scan: { running: true, owner: 'manual', total: 10, done: 9, hits: [] } }));
		await reload;
		// Остальное — из ответа, скан — из события.
		expect(st.ws?.defaultWan).toBe('eth3');
		expect(st.ws?.scan).toMatchObject({ running: false, error: 'boom' });

		// Запрошенное после события новее его.
		api.warpscoutState.mockResolvedValue(state({ scan: { running: false, total: 20, done: 20, hits: [] } }));
		await st.reload();
		expect(st.ws?.scan.total).toBe(20);
	});

	it('keeps a scan event that came before the first state', async () => {
		const answer = late<WarpScoutState>(api.warpscoutState);
		api.warpscoutTargets.mockResolvedValue([]);
		const st = createFreeVpnState();
		stop = st.start();
		warpScanPush.set({ running: true, owner: 'manual', total: 10, done: 3, hits: [] });
		answer(state());
		await vi.waitFor(() => expect(st.ws).not.toBeNull());
		expect(st.ws?.scan.done).toBe(3);
	});

	it('keeps a find-junk event and the obfuscation it applied over an older state', async () => {
		const st = await started();
		const answer = late<WarpScoutState>(api.warpscoutState);
		const reload = st.reload();
		const awg = { signatureProfile: 'dns', jc: 9, jmin: 10, jmax: 20 };
		const attempt = { attempt: 2, total: 5, working: 5, awg } as unknown as WarpJunkAttempt;
		warpFindJunkPush.set({
			runId: 1, running: false, attempt: 2, maxAttempts: 8, thresholdPct: 95, attempts: [attempt], applied: true, appliedAttempt: 2,
		});
		answer(state());
		await reload;
		expect(st.ws?.findJunk?.appliedAttempt).toBe(2);
		expect(st.ws?.config.awg).toEqual(awg);
	});

	it('ignores an older tunnel list that answers last', async () => {
		const st = await started();
		const tunnel = (id: string) => [{ id, name: id } as WarpTunnelRef];
		const older = late<WarpTunnelRef[]>(api.warpscoutTargets);
		const first = st.reloadTargets();
		api.warpscoutTargets.mockResolvedValueOnce(tunnel('new'));
		await st.reloadTargets();
		older(tunnel('old'));
		await first;
		expect(st.targets.map((t) => t.id)).toEqual(['new']);
	});

	describe('refusal of a ProtonVPN action', () => {
		const withKey = (publicKey: string, oldKeys?: string[], protonMoveError?: string) =>
			state({ proton: { source: 'free', publicKey, servers: [], oldKeys }, protonMoveError });
		const errors = () => get(notifications).filter((n) => n.type === 'error').map((n) => n.message);

		it.each([
			['the answer is lost, but the key has changed', withKey('old'), withKey('new'), new ApiNetworkError(), () => m.proton_key_new_failed()],
			['the answer to the first connection is lost', state(), withKey('new'), new ApiNetworkError(), () => m.proton_key_new_failed()],
			['refused, while an earlier move has finished', withKey('k', ['old']), withKey('k'), new Error('отказ'), () => m.proton_fail_rekey()],
		] as [string, WarpScoutState, WarpScoutState, Error, () => string][])(
			'claims only what is known: %s',
			async (_name, before, after, error, title) => {
				const st = await started(before);
				api.warpscoutState.mockResolvedValue(after);
				await st.runProton(() => Promise.reject(error), m.proton_fail_rekey, 'key');
				expect(st.protonFailed?.title()).toBe(title());
				// Плашка на открытой странице — единственное сообщение.
				expect(errors()).toEqual([]);
			},
		);

		it('is judged by the newest state when its own request was overtaken', async () => {
			const st = await started(withKey('old'));
			const own = late<WarpScoutState>(api.warpscoutState);
			const run = st.runProton(() => Promise.reject(new Error('туннель занят')), m.proton_fail_rekey, 'key');
			await vi.waitFor(() => expect(api.warpscoutState).toHaveBeenCalledTimes(2));
			const newer = late<WarpScoutState>(api.warpscoutState);
			void st.reload();
			own(withKey('old'));
			await new Promise((r) => setTimeout(r));
			expect(st.protonBusy).toBe(true);
			newer(withKey('new', ['old'], 'туннель занят'));
			expect(await run).toEqual({ ok: false, renewed: true });
			// Причину уже показывает плашка перевода, второй нет.
			expect(st.protonFailed).toBeNull();
		});

		it.each([
			['key', withKey('old'), () => m.proton_fail_rekey()],
			['server', withKey('old'), () => m.proton_fail_rekey()],
			['key', withKey('new', ['old'], 'туннель занят'), () => m.proton_key_new_failed()],
			['server', withKey('old', ['older'], 'Proton не отвечает'), () => m.proton_move_waiting()],
		] as ['key' | 'server', WarpScoutState, () => string][])(
			'is a single notification once the page is closed: %s',
			async (kind, after, title) => {
				const st = await started(withKey('old'));
				let fail!: (e: Error) => void;
				const run = st.runProton(() => new Promise<void>((_, reject) => (fail = reject)), m.proton_fail_rekey, kind);
				stop?.();
				stop = null;
				api.warpscoutState.mockResolvedValue(after);
				fail(new Error('Proton не отвечает'));
				await run;
				expect(errors()).toEqual([m.failure_action({ action: title(), reason: 'Proton не отвечает' })]);
			},
		);
	});

	it('says why the search cannot start', async () => {
		const account = {
			id: 'dev-1',
			warpPlus: false,
			accountType: 'free',
			addressV4: '172.16.0.2',
			addressV6: '',
			publicKey: 'pub',
			peerPublicKey: 'peer',
			createdAt: '2026-11-12T10:00:00Z',
		};
		const st = await started();
		expect(st.scanBlocked).toBe(m.warpscout_scan_need_account_hint());
		st.ws = state({ account });
		expect(st.scanBlocked).toBe('');
		st.ws = state({ account, engine: { path: '/x', available: false } });
		expect(st.scanBlocked).toBe(m.warpscout_err_engine_missing());
	});
});
