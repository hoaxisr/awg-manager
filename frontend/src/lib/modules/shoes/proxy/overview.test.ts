// Прокси shoes для «Обзора»: запросы — подменой, стор настоящий.
import '$lib/test-utils/dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render } from '@testing-library/svelte';
import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
import { flush } from '$lib/test-utils/flush';
import { proxy, shoesState } from '../fixtures.test-helper';
import { node } from './harness.test-helper';

const h = vi.hoisted(() => ({
	listProxies: vi.fn(),
	updateProxy: vi.fn(),
	getState: vi.fn(),
	getModel: vi.fn(),
	getNodes: vi.fn(),
	listTunnels: vi.fn(),
}));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));
vi.mock('../api', async (orig) => ({ ...(await orig<typeof import('../api')>()), ...h }));

import Feed from '../OverviewProxies.svelte';

const NODES = [node('nl', { name: '🇳🇱 Амстердам' }), node('de', { name: '🇩🇪 Берлин' })];
const sub = { id: 's1', kind: 'subscription' } as never;
const ON = shoesState();
const OFF = shoesState({ running: false, ready: false, right: { held: false, holder: null, lock: null, error: null } });
const answer = (nodes: { key: string; delayMs: number | null; failed?: boolean }[], now = 'nl') => ({
	tunnels: [],
	groups: [],
	proxies: [{ id: 'p1', name: 'x', now, udpNow: null, nodes: nodes.map((n) => ({ name: n.key, udp: true, ...n })) }],
});

async function open(list = [proxy({ nodes: NODES, chosen: 'nl', sources: [sub] })], state = ON) {
	h.getState.mockResolvedValue(state);
	h.listProxies.mockResolvedValue(list);
	const report = vi.fn<(view: OverviewProxies | null) => void>();
	render(Feed, { report });
	await flush();
	return { report, last: () => report.mock.calls.at(-1)![0] };
}

beforeEach(() => {
	h.getNodes.mockResolvedValue(answer([{ key: 'nl', delayMs: 61 }, { key: 'de', delayMs: null }]));
	h.getModel.mockResolvedValue({ rules: [], groups: [], fallback: null });
	h.listTunnels.mockResolvedValue([]);
	h.updateProxy.mockResolvedValue(undefined);
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('прокси shoes на «Обзоре»', () => {
	// Мутации: узел не тот; имя с флагом; счёт узлов без пропущенных; задержка не от узла.
	it('a working proxy: node, delay, kind and link', async () => {
		const { last } = await open();
		expect(last()!.rows[0]).toMatchObject({
			name: proxy().title,
			href: '/engine/shoes/proxy/p1',
			meta: 'Подписка · Узлов: 2',
			via: 'Амстердам',
			ms: 61,
			silent: false,
			on: true,
			badge: { state: 'ok' },
		});
		expect(last()).toMatchObject({ href: '/engine/shoes/proxy', add: '/engine/shoes/proxy?add' });
	});

	// Мутации: не проверенный узел считается мёртвым; мёртвый — нет.
	it('tells a node that failed its test from one not tested yet', async () => {
		h.getNodes.mockResolvedValue(answer([{ key: 'nl', delayMs: null, failed: true }]));
		const dead = await open();
		expect(dead.last()!.rows[0]).toMatchObject({ silent: true, badge: { state: 'err' } });
		cleanup();
		h.getNodes.mockResolvedValue(answer([{ key: 'nl', delayMs: null, failed: false }]));
		const fresh = await open();
		expect(fresh.last()!.rows[0]).toMatchObject({ silent: false, badge: { state: 'ok' } });
	});

	it('a switched off proxy has no node and no delay', async () => {
		const { last } = await open([proxy({ nodes: NODES, chosen: 'nl', enabled: false, sources: [sub] })]);
		expect(last()!.rows[0]).toMatchObject({ on: false, via: undefined, ms: undefined });
	});

	// Мутация: «Обзор» просит свежий список подключений → красный.
	it('does not ask the router for a fresh list', async () => {
		await open();
		expect(h.listTunnels.mock.calls).toEqual([[false]]);
	});

	// Мутации: карточка при выключенном движке или без прокси.
	it('reports nothing without the engine or without proxies', async () => {
		expect((await open(undefined, OFF)).last()).toBeNull();
		cleanup();
		expect((await open([])).last()).toBeNull();
	});

	// Мутация: выключатель пишет другое или ничего.
	it('switches the proxy as its page does', async () => {
		const { last } = await open();
		last()!.toggle('p1', false);
		await flush();
		expect(h.updateProxy).toHaveBeenCalledWith('p1', { enabled: false });
	});
});
