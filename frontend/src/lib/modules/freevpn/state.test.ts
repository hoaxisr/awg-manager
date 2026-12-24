import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { LISTENER_COALESCE_MS, invalidateResource, type ResourceKey } from '$lib/stores/storeRegistry';
import type { FreevpnState } from './api';
import { STATE_DONE, STATE_UNKNOWN_SWAP, TARGETS, parseState, parseTargets } from './fixtures.test-helper';

const api = vi.hoisted(() => ({
	getState: vi.fn(),
	getTargets: vi.fn(),
	listCoreTunnels: vi.fn(),
	getKmodLoaded: vi.fn(),
}));
vi.mock('./api', () => api);

import { createFreeVpnState } from './state.svelte';

const done = parseState(STATE_DONE);
const running: FreevpnState = { ...done, getWarp: { ...done.getWarp, running: true, stage: 'create' } };
const targets = parseTargets(TARGETS);

let stop = () => {};

/** Ответы дошли; время не идёт. */
const settle = () => vi.advanceTimersByTimeAsync(0);

/** Событие ядра: подписчиков будит склейка storeRegistry. */
async function event(key: ResourceKey) {
	invalidateResource(key);
	await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
}

async function started() {
	const s = createFreeVpnState();
	stop = s.start();
	await settle();
	return s;
}

/** Сколько раз прочитаны состояние и список, со сбросом счёта. */
function reads() {
	const n = { state: api.getState.mock.calls.length, tunnels: api.getTargets.mock.calls.length };
	expect(api.listCoreTunnels).toHaveBeenCalledTimes(n.tunnels);
	for (const fn of Object.values(api)) fn.mockClear();
	return n;
}

function deferred<T>() {
	let resolve!: (v: T) => void;
	let reject!: (e: unknown) => void;
	const promise = new Promise<T>((a, b) => ([resolve, reject] = [a, b]));
	return { promise, resolve, reject };
}

function show(visibility: DocumentVisibilityState) {
	Object.defineProperty(document, 'visibilityState', { configurable: true, value: visibility });
	document.dispatchEvent(new Event('visibilitychange'));
}

beforeEach(() => {
	vi.useFakeTimers();
	api.getState.mockResolvedValue(done);
	api.getTargets.mockResolvedValue(targets);
	api.listCoreTunnels.mockResolvedValue([]);
	api.getKmodLoaded.mockResolvedValue(true);
});

afterEach(() => {
	stop();
	stop = () => {};
	Reflect.deleteProperty(document, 'visibilityState');
	for (const fn of Object.values(api)) fn.mockReset();
	vi.useRealTimers();
});

describe('FreeVpnState', () => {
	it('start reads everything once', async () => {
		const s = createFreeVpnState();
		expect(s.tunnelsLoaded).toBe(false);
		stop = s.start();
		await settle();
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect(s.data).toBe(done);
		expect([s.targets, s.masking, s.coreTunnels]).toEqual([targets.targets, targets.obfuscationSources, []]);
		expect([s.tunnelsLoaded, s.kmodLoaded, s.loadError, s.down]).toEqual([true, true, null, null]);
	});

	it('store reloads on freevpn.state', async () => {
		api.getState.mockResolvedValue(running);
		const s = await started();
		reads();
		const next = { ...running };
		api.getState.mockResolvedValue(next);
		await event('freevpn.state');
		// Пока операция идёт, список не меняется: лишних чтений роутера нет.
		expect(reads()).toEqual({ state: 1, tunnels: 0 });
		expect(s.data).toBe(next);
	});

	it.each([
		['done', done],
		['unknown', parseState(STATE_UNKNOWN_SWAP)],
	])('the end of a run re-reads the list: %s', async (_, end) => {
		api.getState.mockResolvedValue(running);
		const s = await started();
		await event('freevpn.state');
		reads();
		const fresh = { ...targets, targets: [] };
		api.getTargets.mockResolvedValue(fresh);
		api.getState.mockResolvedValue(end);
		await event('freevpn.state');
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect(s.targets).toBe(fresh.targets);
	});

	it('the list is re-read even when a later request overtakes the event', async () => {
		const s = await started();
		reads();
		const first = deferred<FreevpnState>();
		api.getState.mockReturnValueOnce(first.promise);
		await event('freevpn.state');
		await s.reload();
		first.resolve(done);
		await settle();
		expect(reads()).toEqual({ state: 2, tunnels: 1 });
	});

	it('tunnels re-reads only the list', async () => {
		await started();
		reads();
		await event('tunnels');
		expect(reads()).toEqual({ state: 0, tunnels: 1 });
	});

	it('stale state response is dropped', async () => {
		const s = await started();
		const [first, second] = [deferred<FreevpnState>(), deferred<FreevpnState>()];
		api.getState.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		void s.reload();
		void s.reload();
		const newer = { ...done };
		second.resolve(newer);
		await settle();
		first.resolve({ ...done });
		await settle();
		expect(s.data).toBe(newer);
	});

	it('stale refusal and stale list are dropped', async () => {
		const s = await started();
		const refused = deferred<FreevpnState>();
		const list = deferred<typeof targets>();
		api.getState.mockReturnValueOnce(refused.promise);
		api.getTargets.mockReturnValueOnce(list.promise);
		void s.reload();
		void s.reloadTunnels();
		await s.reload();
		await s.reloadTunnels();
		refused.reject(new Error('late'));
		list.resolve({ targets: [], obfuscationSources: [] });
		await settle();
		expect(s.loadError).toBeNull();
		expect(s.targets).toBe(targets.targets);
	});

	it('store marks the module absent on 404 and reloads on modules', async () => {
		api.getState.mockRejectedValue(new ApiError('not_found', 'm', 404));
		api.getTargets.mockRejectedValue(new ApiError('not_found', 'm', 404));
		const s = await started();
		expect(s.down).toBe('absent');
		reads();
		api.getState.mockResolvedValue(done);
		api.getTargets.mockResolvedValue(targets);
		await event('modules');
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect([s.down, s.loadError, s.data]).toEqual([null, null, done]);
	});

	it('a failed list is a load error and keeps the previous one', async () => {
		const s = await started();
		const err = new ApiError('freevpn.tunnels_unavailable', 'm', 502);
		api.getTargets.mockRejectedValueOnce(err);
		await event('tunnels');
		expect([s.loadError, s.down]).toEqual([err, null]);
		expect(s.targets).toBe(targets.targets);
		await event('tunnels');
		expect(s.loadError).toBeNull();
	});

	it('unknown kernel module state does not hide the list', async () => {
		api.getKmodLoaded.mockRejectedValue(new Error('x'));
		const s = await started();
		expect([s.kmodLoaded, s.tunnelsLoaded, s.loadError]).toEqual([null, true, null]);
	});

	it('store reloads when the tab becomes visible, not on a timer', async () => {
		await started();
		reads();
		show('hidden');
		await settle();
		expect(reads()).toEqual({ state: 0, tunnels: 0 });
		show('visible');
		await settle();
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect(vi.getTimerCount()).toBe(0);
	});

	it('unsubscribe stops reloads and drops answers on the way', async () => {
		const s = await started();
		reads();
		const late = deferred<FreevpnState>();
		api.getState.mockReturnValueOnce(late.promise);
		await event('freevpn.state');
		reads();
		stop();
		late.resolve({ ...done });
		for (const key of ['freevpn.state', 'tunnels', 'modules'] as const) await event(key);
		show('visible');
		await settle();
		expect(reads()).toEqual({ state: 0, tunnels: 0 });
		expect(s.data).toBe(done);
	});
});
