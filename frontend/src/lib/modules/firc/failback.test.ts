// `failback` при выборе по задержке: `fircd` отказывает в `true` вместе с `select: latency`.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { tunnel } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), v1: h }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

import { proxyServer } from './proxyView.test-helper';
import TuneDrawer from './TuneDrawer.svelte';

const server = proxyServer(h);
const press = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('возврат на первый узел', () => {
	// Мутации: показывать при любом выборе; прятать и при выборе по порядку.
	it('is offered only when nodes go by order', () => {
		const field = () => screen.queryByText(m.m_firc_tune_failback());
		render(TuneDrawer, { tunnel: tunnel('t', { select: 'latency' }), onedit: () => {}, onclose: () => {} });
		expect(field()).toBeNull();
		cleanup();
		render(TuneDrawer, { tunnel: tunnel('t'), onedit: () => {}, onclose: () => {} });
		expect(field()).toBeInTheDocument();
	});

	// Мутация: переход на задержку оставляет сохранённое `failback: true`.
	it.each([
		['the choice itself', () => press(m.m_firc_select_latency())],
		['«avoid slow nodes»', async () => (await fireEvent.click(screen.getByRole('checkbox', { name: m.m_firc_slow() })), flush())],
	])('is not sent as true after switching by %s', async (_, turn) => {
		await server.open({ select: 'order', failback: true });
		await turn();
		await press(m.common_save());
		await press(m.m_proxy_restart());
		expect(server.written()[0]).toMatchObject({ select: 'latency', failback: false });
	});
});
