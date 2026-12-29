// Порядок узлов на странице прокси FIRC: что уходит в `PUT /tunnels` и когда порядок вообще меняют.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { clicksBack, dragRow } from '$lib/test-utils/pointer';
import { tunnel } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), v1: h }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

import { KEYS, proxyServer } from './proxyView.test-helper';

const server = proxyServer(h);
const { open, written } = server;
const keys = () => [...document.querySelectorAll<HTMLElement>('tr[data-node]')].map((r) => r.dataset.node);
const places = () => [...document.querySelectorAll('tr[data-node] .n')].map((n) => n.textContent!.replace(/\D/g, ''));
const press = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
const choose = async (key: string, item: string) => {
	await press(m.m_proxy_menu({ name: key }));
	await fireEvent.click(screen.getByRole('menuitem', { name: item }));
	await flush();
};
const controls = () => ({
	handles: document.querySelectorAll('.awgm-dnd-handle').length,
	arrows: screen.queryAllByRole('button', { name: m.m_proxy_up({ name: 'b' }) }).length,
	reset: screen.queryAllByRole('button', { name: m.m_proxy_reset_order() }).length,
});

afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	return clicksBack();
});

describe('порядок узлов прокси', () => {
	// Мутации: писать из прочитанного раньше; менять чужой туннель; писать не `order`; звать `nodes/first`.
	it('writes the whole set from a fresh read, changing only this order', async () => {
		await open({ order: ['b'] });
		expect(keys()).toEqual(['b', 'a', 'c', 'd']);
		server.saved[0].exclude = ['a'];
		await choose('c', m.m_proxy_put_first());
		expect(written()[0]).toEqual({ ...tunnel('t'), order: ['c', 'b'], exclude: ['a'] });
		expect(written()[1].order).toEqual(['d']);
		expect(keys()).toEqual(['c', 'b', 'a', 'd']);
		expect(places()).toEqual(['1', '2', '3', '4']);
		expect(h.post.mock.calls.map((c) => c[0])).not.toContain('/tunnels/t/nodes/first');
		// Порядок не перезапускает туннель: вопроса о перезапуске нет.
		expect(screen.queryByRole('dialog')).toBeNull();
		await choose('b', m.m_proxy_put_back());
		expect(written()[0].order).toEqual(['c']);
		await press(m.m_proxy_reset_order());
		expect(written()[0].order).toEqual([]);
		expect(keys()).toEqual(KEYS);
	});

	// Мутации: соседи не по порядку `fircd`; не та строка брошена.
	it('moves by arrow and by drag', async () => {
		await open({ order: ['d', 'c'] });
		await press(m.m_proxy_up({ name: 'b' }));
		expect(written()[0].order).toEqual(['d', 'c', 'b']);
		dragRow([...document.querySelectorAll<HTMLElement>('tr[data-node]')], 3, 0, 'before');
		await flush();
		expect(written()[0].order).toEqual(['a', 'd', 'c', 'b']);
	});

	// Мутация: порядок из окна источника не сохранён, а карточка пишет поверх него.
	it('locks the card while the source window left an unsaved order', async () => {
		await open({ sources: [{ id: 's', kind: 'link', link: 'vless://x@a.example:1' }] });
		h.post.mockResolvedValue({ nodes: KEYS.map((key) => ({ key, name: key })) });
		await fireEvent.click(screen.getByRole('button', { name: /^a\.example/ }));
		await flush();
		await press(m.m_firc_preview());
		await press(m.m_firc_node_down({ name: 'a' }));
		await press(m.common_done());
		expect(controls()).toMatchObject({ handles: 0 });
		expect(screen.getByRole('button', { name: m.m_proxy_up({ name: 'b' }) })).toBeDisabled();
		expect(h.put).not.toHaveBeenCalled();
	});

	// Мутации: порядок при выборе по задержке; порядок по черновику, а не по сохранённому.
	it('has no places or controls while the latency choice is saved', async () => {
		await open({ select: 'latency' });
		await fireEvent.click(screen.getByRole('button', { name: m.m_proxy_select_order() }));
		await flush();
		expect(places()).toEqual([]);
		expect(controls()).toEqual({ handles: 0, arrows: 0, reset: 0 });
	});

	// Мутация: ручки и пункты у службы без права записи.
	it('keeps only the places when the panel may not write', async () => {
		await open({ order: ['b'] }, true);
		expect(places()).toEqual(['1', '2', '3', '4']);
		expect(controls()).toEqual({ handles: 0, arrows: 0, reset: 0 });
		expect(screen.queryByRole('button', { name: m.m_proxy_menu({ name: 'b' }) })).toBeNull();
	});

	// Мутации: не запирать на время записи; выключатель прокси жив во время записи порядка; молчать об отказе.
	it('locks while writing and says why on a refusal', async () => {
		const store = await open({ order: ['b'] });
		let refuse!: (e: Error) => void;
		h.put.mockImplementation(() => new Promise((_, no) => (refuse = no)));
		await choose('c', m.m_proxy_put_first());
		expect(controls()).toMatchObject({ handles: 0 });
		expect(screen.getByRole('button', { name: m.m_proxy_reset_order() })).toBeDisabled();
		expect(store.saving).toBe(true);
		refuse(new Error('boom'));
		await flush();
		expect(keys()).toEqual(['b', 'a', 'c', 'd']);
		expect(store.saving).toBe(false);
		expect(store.actionError).not.toBeNull();
		expect(screen.getByRole('alert')).toBeInTheDocument();
	});
});
