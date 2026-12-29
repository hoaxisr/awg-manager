// Стор прокси: что читает и что пишет.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { flush, live, tunnel } from './fixtures.test-helper';
import type { TunnelConfig, TunnelLive } from './tunnelTypes';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));

import { TunnelsStore } from './tunnels.svelte';

let server: TunnelConfig[];
let states: TunnelLive[];

beforeEach(() => {
	server = [tunnel('a', { device: 'tunvless0', sources: [{ kind: 'subscription', url: 'https://s.example/key' }] })];
	states = [];
	h.get.mockImplementation(async (path: string) => {
		if (path === '/tunnels') return { tunnels: server };
		if (path === '/tunnels/state') return { tunnels: states };
		if (path.includes('/desync')) return { keys: [{ key: 'x', wins: 0 }] };
		return { groups: [], interfaces: [] };
	});
});
afterEach(() => vi.resetAllMocks());

async function open() {
	const store = new TunnelsStore();
	await store.load();
	return store;
}

describe('стор прокси', () => {
	// Мутация: писать из памяти — чужая правка потерялась бы.
	it('builds every write from a fresh read', async () => {
		const store = await open();
		server = [...server, tunnel('other', { device: 'tunvless1' })];
		await store.add({ description: 'n', desync: true });
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/tunnels', {
			tunnels: [...server, { id: 'tunnel1', device: 'tunvless2', enable: true, description: 'n', desync: true }],
		});
		h.put.mockClear();
		server = [server[0], tunnel('new', { device: 'tunvless5' })];
		await store.toggle('a', false);
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/tunnels', { tunnels: [{ ...server[0], enable: false }, server[1]] });
		h.put.mockClear();
		await store.remove('a');
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/tunnels', { tunnels: [server[1]] });
	});

	it('restarts by id and reads again', async () => {
		const store = await open();
		h.get.mockClear();
		await store.restart('a');
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/tunnels/a/restart');
		expect(h.get).toHaveBeenCalledWith('/tunnels');
	});

	// Мутации: спрашивать память выключенных; ронять состояния из-за отказа памяти.
	it('reads the memory only of a running bypass and survives its refusal', async () => {
		states = [live('a'), live('b', { desyncKeys: 2 }), live('c', { desyncKeys: 0, status: 'off' })];
		const store = await open();
		expect(store.missed).toEqual({ b: 1 });
		expect(h.get.mock.calls.flat().filter((p) => String(p).includes('desync'))).toEqual(['/tunnels/b/desync?all=1']);
		const answer = h.get.getMockImplementation()!;
		h.get.mockImplementation(async (path: string) => {
			if (path.includes('/desync')) throw new Error('busy');
			return answer(path);
		});
		await store.load();
		expect(store.missed).toEqual({ b: 0 });
		expect(store.states).toHaveLength(3);
	});

	// Мутация: снять подписку на изменения.
	it('reads again on firc.data', async () => {
		vi.useFakeTimers();
		const store = new TunnelsStore();
		const stop = store.start();
		await vi.advanceTimersByTimeAsync(0);
		server = [];
		invalidateResource('firc.data');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		vi.useRealTimers();
		await flush();
		stop();
		expect(store.tunnels).toEqual([]);
	});

	it('keeps the refusal of a write', async () => {
		const store = await open();
		h.put.mockRejectedValue(new Error('no'));
		await store.remove('a');
		expect(store.actionError).toEqual(new Error('no'));
		expect(store.pending.size).toBe(0);
	});
});
