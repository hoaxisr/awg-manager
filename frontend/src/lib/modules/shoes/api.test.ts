import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { onAuthLoss } from '$lib/api/core';
import type { Model } from './api';
import { disable, enable, getModel, getNodes, getState, listTunnels, putModel, select, testDelay } from './api';
import { model, rule, STATE_LIST_FAILED, STATE_OVER_LIMIT } from './fixtures.test-helper';

const fetchMock = vi.fn();
const answer = (body: string | null, status = 200) => new Response(body, { status });

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
});

const sent = () => {
	const [url, init] = fetchMock.mock.calls[0];
	return [init.method, url, init.body === undefined ? undefined : JSON.parse(init.body)];
};

describe('shoes api', () => {
	// Мутация: читать lists_over_limit → красный.
	it('getState reads the module body', async () => {
		fetchMock.mockResolvedValueOnce(answer(STATE_OVER_LIMIT));
		const over = await getState();
		expect(fetchMock.mock.calls[0][0]).toBe('/api/m/shoes/state');
		expect(over.listsOverLimit[0].tag).toBe('ads');
		expect([over.ruleLists[0].overLimit, over.listRouteLimit, over.clientDns]).toEqual([true, 2000, '172.18.0.2']);
		expect(over.ruleCacheError).toMatchObject({ code: 'notSaved', list: 'word-1' });

		fetchMock.mockResolvedValueOnce(answer(STATE_LIST_FAILED));
		const failed = await getState();
		expect(failed.lastError?.code).toBe('shoes.rule_list');
		expect(failed.lastError?.ruleList).toEqual({ tag: 'ads', url: 'https://lists.example/a.srs', via: 't-aaaaaa' });
		expect(failed.right).toEqual({ held: true, holder: 'shoes', lock: null, error: null });
	});

	// Мутация: собрать правило из известных полей → красный.
	it('putModel sends unknown keys untouched', async () => {
		fetchMock.mockResolvedValue(answer(null, 204));
		const known = model({ rules: [rule({ domains: ['a.example'] })] });
		const m = { ...known, future: 1, rules: known.rules.map((r) => ({ ...r, note: 'x' })) } as Model;
		await putModel(m);
		expect(sent()).toEqual(['PUT', '/api/m/shoes/model', m]);
	});

	// Мутация: перепутать enable и disable → красный.
	it.each<[string, () => Promise<unknown>, unknown[]]>([
		['getModel', getModel, ['GET', '/api/m/shoes/model', undefined]],
		['getNodes', getNodes, ['GET', '/api/m/shoes/nodes', undefined]],
		['enable', enable, ['POST', '/api/m/shoes/enable', undefined]],
		['disable', disable, ['POST', '/api/m/shoes/disable', undefined]],
		['testDelay of a tunnel', () => testDelay({ tunnel: 't-a' }), ['POST', '/api/m/shoes/delay', { tunnel: 't-a' }]],
		['testDelay of a group', () => testDelay({ group: 'g' }), ['POST', '/api/m/shoes/delay', { group: 'g' }]],
		['select', () => select('g', { tunnel: 't-a' }), ['POST', '/api/m/shoes/select', { group: 'g', tunnel: 't-a' }]],
	])('%s asks the module', async (_, call, expected) => {
		fetchMock.mockResolvedValue(answer('{"outcome":"ok"}'));
		expect(await call()).toEqual({ outcome: 'ok' });
		expect(sent()).toEqual(expected);
	});

	it('listTunnels asks the core for tunnels and the module for connections of the router', async () => {
		const tunnels = [{ id: 't-a', name: 'A', enabled: true, state: 'running' }];
		const ifaces = [{ id: 'PPPoE0', name: 'Дом', state: 'stopped' }];
		fetchMock.mockImplementation(async (url: string) => answer(JSON.stringify(url === '/api/tunnels' ? tunnels : ifaces)));
		expect(await listTunnels()).toEqual([...tunnels, { id: 'iface:PPPoE0', name: 'Дом', enabled: true, state: 'stopped' }]);
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/api/tunnels', '/api/m/shoes/ifaces']);
	});

	it('listTunnels asks for a fresh list of the router when told to', async () => {
		fetchMock.mockImplementation(async () => answer('[]'));
		await listTunnels(true);
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/api/tunnels', '/api/m/shoes/ifaces?fresh=true']);
	});

	it('goes through apiFor: 401 reaches the shell', async () => {
		const lost = vi.fn();
		const off = onAuthLoss(lost);
		try {
			fetchMock.mockResolvedValue(answer('{"code":"auth_required","message":"m"}', 401));
			await expect(getState()).rejects.toMatchObject({ code: 'auth_required', status: 401 });
		} finally {
			off();
		}
		expect(lost.mock.calls).toEqual([['auth_required']]);
	});
});
