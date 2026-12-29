import { beforeEach, describe, expect, it, vi } from 'vitest';
import { event } from '$lib/test-utils/coreStream';
import { proxy } from '../fixtures.test-helper';
import { ProxiesStore } from './proxies.svelte';

const h = vi.hoisted(() => ({ listProxies: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));

beforeEach(() => {
	vi.useFakeTimers();
	h.listProxies.mockReset();
});

describe('proxies store', () => {
	// Мутация: не подписываться на shoes.state → красный.
	it('rereads on the events of the module and stops with it', async () => {
		h.listProxies.mockResolvedValue([]);
		const store = new ProxiesStore();
		const stop = store.start();
		await event('shoes.proxies');
		await event('shoes.state');
		expect(h.listProxies).toHaveBeenCalledTimes(3);
		stop();
		await event('shoes.proxies');
		expect(h.listProxies).toHaveBeenCalledTimes(3);
	});

	// Мутация: писать ответ без latest() → красный.
	it('a late answer is thrown away, a failure keeps the list', async () => {
		let first!: (v: unknown) => void;
		h.listProxies.mockReturnValueOnce(new Promise((r) => (first = r))).mockResolvedValueOnce([proxy({ title: 'новый' })]);
		const store = new ProxiesStore();
		const slow = store.load();
		await store.load();
		first([proxy({ title: 'старый' })]);
		await slow;
		expect(store.list?.[0].title).toBe('новый');
		h.listProxies.mockRejectedValue(new TypeError('x'));
		await store.load();
		expect([store.list?.[0].title, store.error instanceof TypeError]).toEqual(['новый', true]);
	});
});
