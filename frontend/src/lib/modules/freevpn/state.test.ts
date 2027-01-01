import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { sys } from '$lib/utils/backendAvailability.test-helper';
import type { CheckEntry, CheckEvent, CoreTunnel, FreevpnState } from './api';
import { STATE_DONE, STATE_UNKNOWN_SWAP, TARGETS, parseState, parseTargets } from './fixtures.test-helper';

const api = vi.hoisted(() => ({
	getState: vi.fn(),
	getTargets: vi.fn(),
	listCoreTunnels: vi.fn(),
	getCheckLog: vi.fn(),
}));
vi.mock('./api', () => api);
const system = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/tunnels', () => ({ system }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import { auto, check, down, entry } from './rows.test-helper';
import { createFreeVpnState } from './state.svelte';
import { warpRows } from './rows';
import { pageView } from './view';
import { event, stream } from '$lib/test-utils/coreStream';

const done = parseState(STATE_DONE);
const running: FreevpnState = { ...done, getWarp: { ...done.getWarp, running: true, stage: 'create' } };
const targets = parseTargets(TARGETS);

let stop = () => {};

/** Ответы дошли; время не идёт. */
const settle = () => vi.advanceTimersByTimeAsync(0);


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
	system.mockResolvedValue(sys(true, true));
	api.getCheckLog.mockResolvedValue({ entries: [], next: 0 });
});

afterEach(() => {
	stop();
	stop = () => {};
	Reflect.deleteProperty(document, 'visibilityState');
	for (const fn of Object.values(api)) fn.mockReset();
	vi.useRealTimers();
});

describe('FreeVpnState', () => {
	// Мутации: открытие страницы или возврат на вкладку без свежего списка; свежий и по событию.
	it('asks for a fresh list of the router for a person, not for events', async () => {
		await started();
		expect(api.getTargets.mock.calls).toEqual([[true]]);
		api.getTargets.mockClear();
		show('visible');
		await settle();
		expect(api.getTargets.mock.calls).toEqual([[true]]);
		api.getTargets.mockClear();
		await event('tunnels');
		expect(api.getTargets.mock.calls).toEqual([[false]]);
	});

	it('start reads everything once', async () => {
		const s = createFreeVpnState();
		expect(s.tunnelsLoaded).toBe(false);
		stop = s.start();
		await settle();
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect(s.data).toBe(done);
		expect([s.targets, s.masking, s.coreTunnels]).toEqual([targets.targets, targets.obfuscationSources, []]);
		expect([s.tunnelsLoaded, s.system, s.loadError]).toEqual([true, sys(true, true), null]);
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

	it('a search that began or ended during a run re-reads the list: the status is there', async () => {
		const at = (phase: 'queued' | 'running'): FreevpnState => ({ ...running, autoswap: [auto({ phase })] });
		api.getState.mockResolvedValue(at('running'));
		await started();
		reads();
		await event('freevpn.state');
		expect(reads().tunnels).toBe(0);
		api.getState.mockResolvedValue(at('queued'));
		await event('freevpn.state');
		expect(reads().tunnels).toBe(1);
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

	it('the end of a run is shown together with the list', async () => {
		api.getState.mockResolvedValue(running);
		const s = await started();
		const list = deferred<typeof targets>();
		api.getTargets.mockReturnValue(list.promise);
		api.getState.mockResolvedValue(done);
		// Событие ядра о новом туннеле приходит вместе с событием модуля.
		invalidateResource('freevpn.state');
		await event('tunnels');
		expect(s.data?.getWarp.running).toBe(true);
		const fresh = { ...targets, targets: [] };
		list.resolve(fresh);
		await settle();
		expect([s.data, s.targets]).toEqual([done, fresh.targets]);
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

	it('stale refusal is dropped', async () => {
		const s = await started();
		const refused = deferred<FreevpnState>();
		api.getState.mockReturnValueOnce(refused.promise);
		void s.reload();
		await s.reload();
		refused.reject(new Error('late'));
		await settle();
		expect(s.loadError).toBeNull();
	});

	it('one list read at a time and a single repeat after it', async () => {
		const s = await started();
		reads();
		const [first, second] = [deferred<typeof targets>(), deferred<typeof targets>()];
		api.getTargets.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		await event('tunnels');
		// Поток восстановился: список старят сразу несколько событий.
		for (const key of ['tunnels', 'modules', 'freevpn.state'] as const) await event(key);
		expect(reads().tunnels).toBe(1);
		first.resolve(targets);
		await settle();
		expect(reads().tunnels).toBe(1);
		const fresh = { ...targets, targets: [] };
		second.resolve(fresh);
		await settle();
		expect(reads().tunnels).toBe(0);
		expect(s.targets).toBe(fresh.targets);
	});

	it('a refused list neither hides the end of a run nor counts as read', async () => {
		api.getState.mockResolvedValue(running);
		api.getTargets.mockResolvedValue({ ...targets, targets: [] });
		const s = await started();
		const err = new ApiError('freevpn.tunnels_unavailable', 'm', 502);
		api.getTargets.mockRejectedValue(err);
		api.getState.mockResolvedValue(done);
		await event('freevpn.state');
		expect([s.data, s.loadError, s.tunnelsLoaded]).toEqual([done, err, true]);
		// Новое подключение не прочитано: кнопки получения быть не должно.
		expect(pageView(s, warpRows(s.targets, s.coreTunnels, done, s.masking))).toBe('loadError');
		reads();
		api.getTargets.mockResolvedValue(targets);
		await s.reload();
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect([s.targets, s.loadError]).toEqual([targets.targets, null]);
	});

	it('an answer to a change is shown at once and older state does not undo it', async () => {
		const s = await started();
		const [older, newer] = [deferred<FreevpnState>(), deferred<FreevpnState>()];
		api.getState.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);
		void s.reload();
		void s.apply({ getWarp: running.getWarp });
		expect(s.data?.getWarp.running).toBe(true);
		older.resolve(done);
		await settle();
		expect(s.data?.getWarp.running).toBe(true);
		newer.resolve(running);
		await settle();
		expect(s.data).toBe(running);
	});

	it('a failed first read is retried on modules', async () => {
		api.getState.mockRejectedValue(new ApiError('not_found', 'm', 404));
		api.getTargets.mockRejectedValue(new ApiError('not_found', 'm', 404));
		const s = await started();
		expect(s.loadError).toBeInstanceOf(ApiError);
		reads();
		api.getState.mockResolvedValue(done);
		api.getTargets.mockResolvedValue(targets);
		await event('modules');
		expect(reads()).toEqual({ state: 1, tunnels: 1 });
		expect([s.loadError, s.data]).toEqual([null, done]);
	});

	it('a failed list is a load error and keeps the previous one', async () => {
		const s = await started();
		const err = new ApiError('freevpn.tunnels_unavailable', 'm', 502);
		api.getTargets.mockRejectedValueOnce(err);
		await event('tunnels');
		expect(s.loadError).toBe(err);
		expect(s.targets).toBe(targets.targets);
		await event('tunnels');
		expect(s.loadError).toBeNull();
	});

	it('a silent router does not hide the list nor forget what it can do', async () => {
		system.mockRejectedValue(new Error('x'));
		const s = await started();
		expect([s.system, s.tunnelsLoaded, s.loadError]).toEqual([null, true, null]);
		const info = sys(false, true);
		system.mockResolvedValueOnce(info);
		expect(await s.readSystem()).toBe(info);
		// Разовый отказ известного не стирает.
		expect(await s.readSystem()).toBe(info);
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
		const lateList = deferred<typeof targets>();
		api.getState.mockReturnValueOnce(late.promise);
		api.getTargets.mockReturnValueOnce(lateList.promise);
		await event('tunnels');
		await event('freevpn.state');
		reads();
		stop();
		late.resolve({ ...done });
		lateList.resolve({ ...targets, targets: [] });
		for (const key of ['freevpn.state', 'tunnels', 'modules'] as const) await event(key);
		show('visible');
		await settle();
		expect(reads()).toEqual({ state: 0, tunnels: 0 });
		expect(s.data).toBe(done);
		expect(s.targets).toBe(targets.targets);
	});
});

describe('checks', () => {
	const id = 't-plcaaa';
	const core: CoreTunnel = { id, name: '', wan: 'auto', enabled: true, state: 'running', rx: 0, tx: 0, stale: false, check: check() };
	const says = (name: string, data: unknown = {}) => {
		for (const fn of stream.get(name) ?? []) fn(data);
	};
	const checked = (e: CheckEntry, state = check()) => says('pingcheck', { entry: e, check: state } satisfies CheckEvent);
	const numbers = (s: { checks: Record<string, CheckEntry[]> }) => s.checks[id]?.map((e) => e.n);
	const calls = () => Object.values(api).reduce((n, fn) => n + fn.mock.calls.length, 0);

	beforeEach(() => {
		api.listCoreTunnels.mockResolvedValue([core]);
		api.getCheckLog.mockResolvedValue({ entries: [entry(100), entry(101)], next: 103 });
	});

	it('the strip starts from the log of own WARP tunnels', async () => {
		const s = await started();
		expect(api.getCheckLog.mock.calls).toEqual([[id, undefined]]);
		expect(numbers(s)).toEqual([100, 101]);
	});

	it('stream appends without a request', async () => {
		const s = await started();
		const before = calls();
		checked(entry(104, { ok: false, cause: 'no_link' }), down());
		await settle();
		expect(calls()).toBe(before);
		expect(numbers(s)).toEqual([100, 101, 104]);
		// Состояние проверки приходит тем же событием.
		expect(s.coreTunnels[0].check.state).toBe('down');
	});

	it('a pause without a probe waits for the list', async () => {
		const s = await started();
		checked(entry(104, { ok: false, cause: 'no_link' }), down());
		checked(entry(105, { ok: false, threshold: 0, transition: 'paused' }), check({ state: 'paused', last: undefined }));
		await settle();
		expect(numbers(s)).toEqual([100, 101, 104]);
		expect(s.coreTunnels[0].check.state).toBe('down');
	});

	it('reconnect fetches the gap by number, without duplicates', async () => {
		const s = await started();
		// 104 — соседний туннель: номера общие, пропуска нет.
		checked(entry(104, { id: 't-other' }));
		checked(entry(105));
		api.getCheckLog.mockClear();
		api.getCheckLog.mockResolvedValue({ entries: [entry(105), entry(106), entry(107)], next: 107 });
		says('connected');
		checked(entry(107));
		await settle();
		expect(api.getCheckLog.mock.calls).toEqual([[id, 105]]);
		expect(numbers(s)).toEqual([100, 101, 105, 106, 107]);
	});

	it('an event after a gap does not hide the gap', async () => {
		const s = await started();
		// Соединение восстановилось, но до чтения журнала успело прийти свежее событие.
		checked(entry(110));
		says('connected');
		expect(api.getCheckLog.mock.lastCall).toEqual([id, 103]);
		await settle();
		expect(numbers(s)).toContain(110);
	});

	it('the list read does not undo a check that came meanwhile', async () => {
		const s = await started();
		const list = deferred<CoreTunnel[]>();
		api.listCoreTunnels.mockReturnValueOnce(list.promise);
		await event('tunnels');
		checked(entry(104), down());
		list.resolve([core]);
		await settle();
		expect(s.coreTunnels[0].check.state).toBe('down');
	});

	it('an unread log leaves the page whole and is read with the next list', async () => {
		api.getCheckLog.mockRejectedValueOnce(new Error('x'));
		const s = await started();
		expect([s.loadError, s.checks[id]]).toEqual([null, undefined]);
		await event('tunnels');
		expect(numbers(s)).toEqual([100, 101]);
	});

	it('the tab that comes back reads what it missed', async () => {
		await started();
		api.getCheckLog.mockClear();
		show('visible');
		await settle();
		expect(api.getCheckLog.mock.calls).toEqual([[id, 103]]);
		expect(vi.getTimerCount()).toBe(0);
	});

	it('the answer to the switch replaces only its row', async () => {
		const other = auto({ tunnelId: 't-2' });
		api.getState.mockResolvedValue({ ...done, autoswap: [auto(), other] });
		const s = await started();
		api.getState.mockReturnValueOnce(new Promise(() => {}));
		void s.applyAutoswap(auto({ enabled: false }));
		expect(s.data?.autoswap).toEqual([auto({ enabled: false }), other]);
	});

	it('nothing is applied after the page is left', async () => {
		const s = await started();
		stop();
		checked(entry(104), down());
		expect(numbers(s)).toEqual([100, 101]);
		expect(s.coreTunnels[0].check.state).toBe('ok');
	});
});
