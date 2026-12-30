// Обе страницы прокси целиком: запросы — подменой, стор и компоненты настоящие.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { buildMenu, NAV_SECTIONS } from '$lib/components/layout/navMenu';
import type { ModuleRow } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import manifest from '../../../../../../rust/crates/awgm-mod-shoes/manifest.json';
import { model, proxy, shoesState } from '../fixtures.test-helper';
import { flush } from '$lib/test-utils/flush';
import { node, press } from './harness.test-helper';

const h = vi.hoisted(() => ({
	listProxies: vi.fn(),
	updateProxy: vi.fn(),
	removeProxy: vi.fn(),
	selectNode: vi.fn(),
	setNode: vi.fn(),
	testProxyDelay: vi.fn(),
	getState: vi.fn(),
	getModel: vi.fn(),
	getNodes: vi.fn(),
	listTunnels: vi.fn(),
	goto: vi.fn(),
	id: 'p1',
}));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));
vi.mock('../api', async (orig) => ({ ...(await orig<typeof import('../api')>()), ...h }));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://localhost/', () => ({ id: h.id })));

import List from '../../../../routes/(m-shoes)/engine/shoes/proxy/+page.svelte';
import One from '../../../../routes/(m-shoes)/engine/shoes/proxy/[id]/+page.svelte';

const ON = shoesState();
const OFF = shoesState({ running: false, ready: false, right: { held: false, holder: null, lock: null, error: null } });
const NODES = [node('nl', { name: '🇳🇱 NL-1' }), node('de', { name: '🇩🇪 DE-1' })];
const BUSY = proxy({ nodes: NODES, chosen: 'nl', usedIn: { rules: [0], groups: [], fallback: false } });
let saved = proxy({ nodes: NODES, chosen: 'nl' });
const answer = () => ({
	tunnels: [],
	groups: [],
	proxies: [{ id: 'p1', name: 'x', now: 'nl', udpNow: null, nodes: NODES.map((n) => ({ key: n.key, name: n.name, delayMs: null, udp: true })) }],
});

async function open(page: typeof List, state = ON, list = [saved], id = 'p1') {
	h.id = id;
	h.getState.mockResolvedValue(state);
	h.listProxies.mockResolvedValue(list);
	render(page);
	await flush();
}
const menu = async (name: string, item: string) => {
	await press(m.m_proxy_menu({ name }));
	await fireEvent.click(screen.getByRole('menuitem', { name: item }));
	await flush();
};

beforeEach(() => {
	h.getModel.mockResolvedValue(model());
	h.getNodes.mockResolvedValue(answer());
	h.listTunnels.mockResolvedValue([{ id: 't1', name: 'Дом', enabled: true, state: 'running' }]);
	h.updateProxy.mockResolvedValue(saved);
	h.removeProxy.mockResolvedValue(undefined);
	h.selectNode.mockResolvedValue(undefined);
	saved = proxy({ nodes: NODES, chosen: 'nl' });
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('прокси shoes', () => {
	// Мутация: страница прокси открывается без свежего списка подключений → красный.
	it('asks for a fresh list of connections when the page is opened', async () => {
		await open(One);
		expect(h.listTunnels.mock.calls).toEqual([[true]]);
	});

	// Мутации: писать состояние мимо ручки; терять выбранный узел.
	it('switches between hand pick and automatic', async () => {
		await open(One);
		await press('DE-1');
		expect(h.selectNode).toHaveBeenCalledExactlyOnceWith('p1', 'de');
		await press(m.m_shoes_proxy_pick_fastest());
		expect(h.updateProxy).toHaveBeenCalledExactlyOnceWith('p1', { pick: 'fastest' });
		cleanup();
		saved = proxy({ nodes: NODES, pick: 'fastest' });
		await open(One, ON, [saved]);
		expect(screen.queryByRole('button', { name: 'DE-1' })).toBeNull();
		await press(m.m_proxy_select_order());
		await press(m.m_shoes_proxy_pick_manual());
		expect(h.updateProxy).toHaveBeenLastCalledWith('p1', { pick: 'manual' });
	});

	// Мутации: подключения роутера без своего раздела; потерянный выход пропал из выбора.
	it('goes out through a connection of the router, and a lost one stays chosen', async () => {
		h.listTunnels.mockResolvedValue([
			{ id: 't1', name: 'Дом', enabled: true, state: 'running' },
			{ id: 'iface:PPPoE0', name: 'Провайдер', enabled: true, state: 'running' },
		]);
		await open(One, ON, [proxy({ nodes: NODES, uplink: 'iface:L2TP0' })]);
		const uplink = `${m.m_proxy_uplink()}: L2TP0 (нет в роутере)`;
		await press(uplink);
		expect(screen.getByText('Подключения роутера')).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('option', { name: /Провайдер/ }));
		await flush();
		expect(h.updateProxy).toHaveBeenCalledExactlyOnceWith('p1', { uplink: 'iface:PPPoE0' });
	});

	// Мутации: мерить не тот узел; не показать неответ узла без замера.
	it('probes one node and all, naming the silent one', async () => {
		h.testProxyDelay.mockImplementation(async (_: string, only?: string) =>
			only ? { outcome: 'ok', delayMs: 41 } : { members: { nl: 55 } },
		);
		await open(One);
		await menu('DE-1', m.m_proxy_probe());
		expect(h.testProxyDelay).toHaveBeenLastCalledWith('p1', 'de');
		expect(within(document.querySelector('tr[data-node="de"]') as HTMLElement).getByText(/41/)).toBeInTheDocument();
		await press(m.m_proxy_probe_all());
		expect(h.testProxyDelay).toHaveBeenLastCalledWith('p1', undefined);
		expect(screen.getByText(m.m_shoes_proxy_timeout())).toBeInTheDocument();
	});

	// Мутации: показать список и при выключенном движке.
	it('says only that routing is off', async () => {
		for (const page of [List, One]) {
			await open(page, OFF);
			expect(screen.getByText(m.m_proxy_off())).toBeInTheDocument();
			expect(screen.queryByText('NL-1')).toBeNull();
			expect(screen.queryByRole('button', { name: m.m_proxy_add() })).toBeNull();
			cleanup();
		}
	});

	// Мутации: удалить занятый; не назвать место.
	it('does not delete a used proxy and names the places', async () => {
		await open(One, ON, [BUSY]);
		await menu(BUSY.title, m.common_delete());
		expect(screen.getByText(m.m_shoes_proxy_used_title())).toBeInTheDocument();
		expect(document.body).toHaveTextContent(m.m_shoes_proxy_error_in_use({ places: 'правило 1' }));
		await press(m.m_shoes_proxy_open_routing());
		expect(h.removeProxy).not.toHaveBeenCalled();
		expect(h.goto).toHaveBeenCalledWith('/engine/shoes');
	});

	it('deletes an unused proxy after the question and returns to the list', async () => {
		await open(One);
		await menu(saved.title, m.common_delete());
		expect(h.removeProxy).not.toHaveBeenCalled();
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_delete() }).at(-1)!);
		await flush();
		expect(h.removeProxy).toHaveBeenCalledExactlyOnceWith('p1');
		expect(h.goto).toHaveBeenCalledWith('/engine/shoes/proxy', { replaceState: true });
	});

	it('a deleted proxy by direct link and an empty list say so', async () => {
		await open(One, ON, [saved], 'нет');
		expect(screen.getByText(m.m_proxy_missing())).toBeInTheDocument();
		cleanup();
		await open(List, ON, []);
		expect(screen.getByText(m.m_proxy_none())).toBeInTheDocument();
	});

	// Мутации: не показать текущий узел и ссылку на страницу прокси.
	it('the tile shows the current node and leads to the proxy', async () => {
		await open(List);
		expect(screen.getByRole('link', { name: saved.title })).toHaveAttribute('href', '/engine/shoes/proxy/p1');
		expect(document.querySelector('[data-node$="NL-1"]')).toBeInTheDocument();
	});

	// Мутация: убрать пункт из манифеста.
	it('has a menu item beside the tunnels', () => {
		const row = { name: 'shoes', state: 'running', menu: manifest.menu } as unknown as ModuleRow;
		const internet = buildMenu(NAV_SECTIONS, [row], 'ru').find((s) => s.id === 'internet')!;
		expect(internet.items.map((i) => [i.label(), i.href])).toContainEqual(['Прокси', '/engine/shoes/proxy']);
	});
});
