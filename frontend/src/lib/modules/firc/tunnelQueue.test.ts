import { beforeEach, describe, expect, it, vi } from 'vitest';
import { tunnel } from './fixtures.test-helper';
import type { TunnelConfig } from './tunnelTypes';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), v1: { get: h.get, put: h.put, post: h.post } }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));

import { TunnelDraft } from './tunnelDraft.svelte';
import { TunnelsStore } from './tunnels.svelte';

let saved: TunnelConfig[];

beforeEach(() => {
	saved = [tunnel('a'), tunnel('b')];
	h.get.mockImplementation(async (path: string) =>
		path === '/tunnels' ? { tunnels: structuredClone(saved) } : path === '/tunnels/state' ? { tunnels: [] } : { groups: [], interfaces: [] },
	);
	h.put.mockImplementation(async (_: string, body: { tunnels: TunnelConfig[] }) => {
		await new Promise((done) => setTimeout(done));
		saved = body.tunnels;
	});
	h.post.mockResolvedValue({ nodes: [] });
});

describe('очередь записи набора', () => {
	// Мутации: писать без очереди — вторая запись затирает первую; мимо очереди пустить черновик или узел.
	it('keeps the switch, the node and the draft made at once', async () => {
		const store = new TunnelsStore();
		await store.load();
		const draft = new TunnelDraft(store, 'a');
		draft.edit({ description: 'имя' });
		await Promise.all([draft.save(), store.toggle('a', false), store.exclude('a', 'n', false), store.toggle('b', false)]);
		expect(saved[0]).toMatchObject({ description: 'имя', enable: false, exclude: ['n'] });
	});

	// Мутация: запирать страницу на время проверки узлов.
	it('is busy with a write of the set or a node, not with a probe', async () => {
		const store = new TunnelsStore();
		let finish = () => {};
		h.post.mockImplementation((path: string) =>
			path === '/tunnels/probe' ? new Promise((done) => (finish = () => done({ nodes: [] }))) : Promise.resolve({ nodes: [] }),
		);
		const probe = store.probe('a');
		expect(store.pending.size).toBe(1);
		expect(store.saving).toBe(false);
		finish();
		await probe;
		const write = store.exclude('a', 'n', false);
		expect(store.saving).toBe(true);
		await write;
	});
});
