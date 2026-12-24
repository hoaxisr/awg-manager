import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogView, ModuleRow, Progress } from '$lib/api/coreModules';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { ComponentsState } from './componentsState.svelte';
import { catalog, pending, row, single } from './fixtures.test-helper';

const { listModules, getCatalog, streams } = vi.hoisted(() => ({
	listModules: vi.fn<() => Promise<ModuleRow[]>>(),
	getCatalog: vi.fn<() => Promise<CatalogView>>(),
	streams: new Map<string, (data: unknown) => void>(),
}));
vi.mock('$lib/api/coreModules', () => ({ listModules, getCatalog }));
vi.mock('$lib/api/coreBridge', () => ({
	onCoreStream: (name: string, fn: (data: unknown) => void) => {
		streams.set(name, fn);
		return () => streams.delete(name);
	},
}));

let state: ComponentsState;
let stop: () => void;
const flush = () => vi.advanceTimersByTimeAsync(0);
const names = () => state.list?.map((r) => r.name);

const progress: Progress = { name: 'tg', step: 'download', done: 1, total: 2 };
const busy = catalog({ operation: single('tg', 'install') });

/** Ответ, который придёт, когда скажут. */
function later() {
	const list = Promise.withResolvers<ModuleRow[]>();
	listModules.mockReturnValueOnce(list.promise);
	return list;
}

beforeEach(() => {
	vi.useFakeTimers();
	listModules.mockResolvedValue([row('firc')]);
	getCatalog.mockResolvedValue(catalog());
	state = new ComponentsState();
	stop = () => {};
});
afterEach(() => {
	stop();
	vi.useRealTimers();
	vi.restoreAllMocks();
	listModules.mockReset();
	getCatalog.mockReset();
});

describe('ComponentsState', () => {
	it('state reloads on modules invalidation', async () => {
		stop = state.start();
		await flush();
		expect(names()).toEqual(['firc']);
		listModules.mockResolvedValue([row('firc'), row('tg')]);
		invalidateResource('modules', 'installed');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(names()).toEqual(['firc', 'tg']);
	});

	it('reloads when the tab is shown again, not when it is hidden', async () => {
		stop = state.start();
		await flush();
		const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(listModules).toHaveBeenCalledTimes(1);
		visibility.mockReturnValue('visible');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(listModules).toHaveBeenCalledTimes(2);
		await flush();
	});

	it('stale response is dropped', async () => {
		const [first, second] = [later(), later()];
		void state.reload();
		void state.reload();
		second.resolve([row('new')]);
		await flush();
		expect(names()).toEqual(['new']);
		first.resolve([row('old')]);
		await flush();
		expect(names()).toEqual(['new']);
	});

	it('first load failure is reported and cleared by a later success', async () => {
		const e = new Error('ядро не ответило');
		listModules.mockRejectedValueOnce(e);
		await state.reload();
		expect(state.loadError).toBe(e);
		expect(state.list).toBeNull();
		await state.reload();
		expect(state.loadError).toBeNull();
		expect(names()).toEqual(['firc']);
	});

	it('an answer is shown while the next request is still in flight', async () => {
		const [first, second] = [later(), later()];
		void state.reload();
		void state.reload();
		first.resolve([row('first')]);
		await flush();
		expect(names()).toEqual(['first']);
		second.resolve([row('second')]);
		await flush();
		expect(names()).toEqual(['second']);
	});

	it('a failure followed by another request is not reported', async () => {
		const [first, second] = [later(), later()];
		void state.reload();
		void state.reload();
		first.reject(new Error('обрыв'));
		await flush();
		expect(state.loadError).toBeNull();
		second.resolve([row('new')]);
		await flush();
		expect(names()).toEqual(['new']);
	});

	it('reload failure keeps previous data and is reported until the latest request succeeds', async () => {
		getCatalog.mockResolvedValue(busy);
		await state.reload();
		const e = new Error('обрыв');
		getCatalog.mockRejectedValueOnce(e);
		listModules.mockResolvedValueOnce([row('other')]);
		await state.reload();
		expect(names()).toEqual(['firc']);
		expect(state.catalog).toBe(busy);
		expect(state.loadError).toBeNull();
		expect(state.reloadError).toBe(e);
		const [first, second] = [later(), later()];
		void state.reload();
		void state.reload();
		first.resolve([row('firc')]);
		await flush();
		// Последний запрос ещё не ответил.
		expect(state.reloadError).toBe(e);
		second.resolve([row('firc')]);
		await flush();
		expect(state.reloadError).toBeNull();
	});

	it('progress follows the stream and goes away with the operation', async () => {
		getCatalog.mockResolvedValue(busy);
		stop = state.start();
		await flush();
		streams.get('modules:progress')?.(progress);
		expect(state.progress).toEqual(progress);
		await state.reload();
		expect(state.progress).toEqual(progress);
		getCatalog.mockResolvedValue(catalog());
		await state.reload();
		expect(state.progress).toBeNull();
	});

	it('an answer requested before the progress does not erase it', async () => {
		stop = state.start();
		await flush();
		const first = later();
		void state.reload();
		streams.get('modules:progress')?.(progress);
		first.resolve([row('firc')]);
		await flush();
		expect(state.catalog?.operation).toBeNull();
		expect(state.progress).toEqual(progress);
		await state.reload();
		expect(state.progress).toBeNull();
	});

	it('remembers the title of a downloaded third-party component until the next download', async () => {
		const see = async (over: Parameters<typeof catalog>[0]) => {
			getCatalog.mockResolvedValue(catalog(over));
			await state.reload();
			return state.third && state.third.title.ru;
		};
		expect(await see({})).toBeUndefined();
		expect(await see({ pending: pending() })).toBe('Foo');
		expect(await see({ operation: single('x-foo', 'install') })).toBe('Foo');
		expect(await see({ operation: single(null, 'probe') })).toBeNull();
	});

	it('stop drops every subscription', async () => {
		state.start()();
		await flush();
		invalidateResource('modules');
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(listModules).toHaveBeenCalledTimes(1);
		expect(streams.size).toBe(0);
	});
});
