// Страница прокси в тесте над подменённым `fircd`: набор в памяти, состояние из него. Подмены действуют и в тесте,
// который этот файл ввозит.
import { render } from '@testing-library/svelte';
import { vi } from 'vitest';
import { flush } from '$lib/test-utils/flush';
import { live, node, tunnel } from './fixtures.test-helper';
import ProxyView from './ProxyView.svelte';
import { TunnelsStore } from './tunnels.svelte';
import type { TunnelConfig } from './tunnelTypes';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), v1: h }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

export const KEYS = ['a', 'b', 'c', 'd'];

export const server = {
	saved: [] as TunnelConfig[],
	/** Последнее записанное. */
	written: () => h.put.mock.lastCall?.[1].tunnels as TunnelConfig[],
	/** Прокси `t` с этими полями рядом с чужим; страница открыта. */
	async open(changes: Partial<TunnelConfig> = {}, readonly = false) {
		server.saved = [tunnel('t', changes), tunnel('other', { order: ['d'] })];
		h.get.mockImplementation(async (path: string) => {
			if (path === '/tunnels') return { tunnels: structuredClone(server.saved) };
			if (path === '/tunnels/state') return { tunnels: states(server.saved) };
			return { groups: [], interfaces: [] };
		});
		h.put.mockImplementation(async (_: string, body: { tunnels: TunnelConfig[] }) => void (server.saved = body.tunnels));
		h.post.mockResolvedValue({ nodes: [] });
		const store = new TunnelsStore();
		await store.load();
		render(ProxyView, { store, id: 't', readonly });
		await flush();
		return store;
	},
};

/** `fircd`: перечисленные в `order` первыми, остальные как пришли из источника. */
const states = (saved: TunnelConfig[]) =>
	saved.map((t) => {
		const order = (t.order ?? []).filter((k) => KEYS.includes(k));
		const keys = [...order, ...KEYS.filter((k) => !order.includes(k))];
		return live(t.id, { nodes: keys.map((k) => node(k, 'reserve')) });
	});

export { h };
