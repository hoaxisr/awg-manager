// Порядок узлов на странице прокси: что уходит в запрос при каждом способе переставить.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { clicksBack, dragRow } from '$lib/test-utils/pointer';
import { model, proxy, shoesState } from '../fixtures.test-helper';
import { node, press, type } from './harness.test-helper';
import { pinnedAfterMove } from './pinning';
import { proxyErrorText } from './proxyWords';

const h = vi.hoisted(() => ({ listProxies: vi.fn(), updateProxy: vi.fn(), getState: vi.fn(), getModel: vi.fn(), getNodes: vi.fn(), listTunnels: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));
vi.mock('../api', async (orig) => ({ ...(await orig<typeof import('../api')>()), ...h }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://localhost/', () => ({ id: 'p1' })));

import One from '../../../../routes/(m-shoes)/engine/shoes/proxy/[id]/+page.svelte';

const ALL = Array.from({ length: 20 }, (_, i) => `k${i}`);
const TEN = ALL.slice(0, 10);
type Saved = Parameters<typeof proxy>[0];
let saved: Saved;

/** Сервер: закреплённые первыми, остальные как пришли. */
const answer = () => {
	const pinned = saved!.nodeOrder ?? [];
	const keys = [...pinned, ...ALL.filter((k) => !pinned.includes(k))];
	return [proxy({ pick: 'first', ...saved, nodes: keys.map((k) => node(k)) })];
};

async function open(changes: Saved = {}) {
	saved = changes;
	h.listProxies.mockImplementation(async () => answer());
	render(One);
	await flush();
}

const rows = () => [...document.querySelectorAll<HTMLElement>('tr[data-node]')];
const keys = () => rows().map((r) => r.dataset.node);
const row = (key: string) => rows().find((r) => r.dataset.node === key)!;
const places = () => rows().map((r) => Number(r.querySelector('.n')?.textContent!.replace(/\D/g, '')));
const handles = () => document.querySelectorAll('.awgm-dnd-handle').length;
const sent = () => h.updateProxy.mock.lastCall?.[1];
const items = async (key: string) => {
	await press(m.m_proxy_menu({ name: key }));
	return screen.getAllByRole('menuitem').map((i) => i.textContent!.trim());
};
const choose = async (key: string, item: string) => {
	await items(key);
	await fireEvent.click(screen.getByRole('menuitem', { name: item }));
	await flush();
};
const reset = () => screen.queryByRole('button', { name: m.m_proxy_reset_order() });

beforeEach(() => {
	h.getModel.mockResolvedValue(model());
	h.getState.mockResolvedValue(shoesState());
	h.listTunnels.mockResolvedValue([]);
	// Работает k14: в свёрнутом списке он после первых десяти.
	h.getNodes.mockResolvedValue({ tunnels: [], groups: [], proxies: [{ id: 'p1', name: 'x', now: 'k14', udpNow: null, nodes: [] }] });
	h.updateProxy.mockImplementation(async (_: string, edit: Saved) => void (saved = { ...saved, ...edit }));
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	return clicksBack();
});

describe('порядок узлов', () => {
	// Мутации: номер по видимой строке; считать место по видимым строкам; закрепить один брошенный узел.
	it('a drop in the folded list pins everything down to the place, by the whole list', async () => {
		await open();
		expect(keys()).toEqual([...TEN, 'k14']);
		expect(places()).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 15]);
		expect(reset()).toBeNull();
		dragRow(rows(), 10, 2, 'before');
		await flush();
		expect(sent()).toEqual({ nodeOrder: ['k0', 'k1', 'k14'] });
		expect(keys().slice(0, 3)).toEqual(['k0', 'k1', 'k14']);
		expect(screen.getByText(m.m_proxy_moved({ at: 3, of: 20 }))).toBeInTheDocument();
	});

	// Мутации: терять закреплённых ниже места; «сбросить» шлёт не пустое.
	it('pinned below the place stay; reset lets all go', async () => {
		await open({ nodeOrder: ['k5', 'k6', 'k7'] });
		dragRow(rows(), 0, 1, 'after');
		await flush();
		expect(sent()).toEqual({ nodeOrder: ['k6', 'k5', 'k7'] });
		await clicksBack();
		await fireEvent.click(reset()!);
		await flush();
		expect(sent()).toEqual({ nodeOrder: [] });
		expect(keys()).toEqual([...TEN, 'k14']);
		expect(reset()).toBeNull();
	});

	// Мутации: «первым» закрепляет всё выше; «на место» есть у незакреплённого.
	it('the menu puts one node first and returns a pinned one', async () => {
		await open({ nodeOrder: ['k3'] });
		expect(await items('k14')).not.toContain(m.m_proxy_put_back());
		await press(m.m_proxy_menu({ name: 'k14' }));
		await choose('k14', m.m_proxy_put_first());
		expect(sent()).toEqual({ nodeOrder: ['k14', 'k3'] });
		await choose('k3', m.m_proxy_put_back());
		expect(sent()).toEqual({ nodeOrder: ['k14'] });
	});

	// Мутации: сосед по видимым строкам; не вести фокус.
	it('an arrow moves by one in the whole list and keeps the focus', async () => {
		await open();
		await press(m.m_proxy_up({ name: 'k14' }));
		expect(sent()).toEqual({ nodeOrder: [...ALL.slice(0, 13), 'k14'] });
		await press(m.m_proxy_down({ name: 'k0' }));
		expect(keys().slice(0, 2)).toEqual(['k1', 'k0']);
		expect(document.activeElement).toBe(screen.getByRole('button', { name: m.m_proxy_down({ name: 'k0' }) }));
	});

	// Мутации: ручки при поиске; пропасть пункту «первым».
	it('search leaves only «put first»', async () => {
		await open();
		await type(m.m_proxy_search(), 'k1');
		expect(handles()).toBe(0);
		expect(screen.queryByRole('button', { name: m.m_proxy_up({ name: 'k1' }) })).toBeNull();
		expect(places().slice(0, 2)).toEqual([2, 11]);
		await choose('k11', m.m_proxy_put_first());
		expect(sent()).toEqual({ nodeOrder: ['k11'] });
	});

	// Мутации: порядок в любом режиме.
	it.each(['manual', 'fastest'] as const)('%s has no places, handles or items', async (pick) => {
		await open({ pick, nodeOrder: ['k3'] });
		expect(keys()[0]).toBe('k3');
		expect(document.querySelector('.n, .move')).toBeNull();
		expect(handles()).toBe(0);
		expect(reset()).toBeNull();
		const menu = await items('k3');
		expect(menu).not.toContain(m.m_proxy_put_first());
		expect(menu).not.toContain(m.m_proxy_put_back());
	});

	// Мутации: не запирать на время записи; показать новое место при отказе; молчать об отказе.
	it('locks while writing; a refusal keeps the order and says why', async () => {
		await open({ nodeOrder: ['k3'] });
		let refuse!: (e: Error) => void;
		h.updateProxy.mockImplementation(() => new Promise((_, no) => (refuse = no)));
		await choose('k5', m.m_proxy_put_first());
		expect(handles()).toBe(0);
		expect(reset()).toBeDisabled();
		refuse(new ApiError('shoes.invalid_proxy', '', 400));
		await flush();
		expect(keys()[0]).toBe('k3');
		expect(handles()).toBeGreaterThan(0);
		expect(screen.getByText(proxyErrorText(new ApiError('shoes.invalid_proxy', '', 400)))).toBeInTheDocument();
	});

	it('a drop where the row was is nothing', () => {
		expect(pinnedAfterMove(['a', 'b'], [], 'a', 'b', 'before')).toBeNull();
	});
});
