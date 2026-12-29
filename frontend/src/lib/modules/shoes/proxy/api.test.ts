import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from './api';

const fetchMock = vi.fn();

beforeEach(() => vi.stubGlobal('fetch', fetchMock));
afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
});

const keep = [{ word: 'nl' }];

describe('proxy api', () => {
	// Мутация: перепутать путь или метод → красный.
	it.each<[string, () => Promise<unknown>, string, string, unknown?]>([
		['list', api.listProxies, 'GET', '/proxies'],
		['create', () => api.createProxy({ title: 't' }), 'POST', '/proxies', { title: 't' }],
		['update', () => api.updateProxy('p1', { uplink: null }), 'PUT', '/proxies/p1', { uplink: null }],
		['remove', () => api.removeProxy('p1'), 'DELETE', '/proxies/p1'],
		['preview', () => api.postPreview({ url: 'https://a' }), 'POST', '/sources/preview', { url: 'https://a' }],
		['add', () => api.addSource('p1', { kind: 'links', text: 'x' }), 'POST', '/proxies/p1/sources', { kind: 'links', text: 'x' }],
		['save', () => api.updateSource('p1', 's1', { keep, drop: [] }), 'PUT', '/proxies/p1/sources/s1', { keep, drop: [] }],
		['refresh', () => api.refreshSource('p1', 's1'), 'POST', '/proxies/p1/sources/s1/refresh'],
		['removeSource', () => api.removeSource('p1', 's1'), 'DELETE', '/proxies/p1/sources/s1'],
		['reveal', () => api.revealSource('p1', 's1'), 'GET', '/proxies/p1/sources/s1/reveal'],
		['node', () => api.setNode('p1', 'k', false), 'PUT', '/proxies/p1/nodes/k', { enabled: false }],
		['select', () => api.selectNode('p1', 'k'), 'POST', '/select', { proxy: 'p1', node: 'k' }],
		['delay', () => api.testProxyDelay('p1'), 'POST', '/delay', { proxy: 'p1' }],
	])('%s asks the module', async (_, call, method, path, body) => {
		fetchMock.mockResolvedValue(new Response('{}'));
		await call();
		const [url, init] = fetchMock.mock.calls[0];
		expect([init.method, url, init.body === undefined ? undefined : JSON.parse(init.body)]).toEqual([
			method,
			`/api/m/shoes${path}`,
			body,
		]);
	});
});
