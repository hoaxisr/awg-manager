import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { ClientRoute } from '$lib/types';

const h = vi.hoisted(() => ({ toggle: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { toggleClientRoute: h.toggle } }));

import { clientRoutesStore } from '$lib/stores/routing';
import ClientRoutesTab from './ClientRoutesTab.svelte';

const row = (id: string): ClientRoute =>
	({ id, clientIp: '192.168.1.5', clientHostname: id, tunnelId: 't1', fallback: 'drop', enabled: true });
const toggles = () => screen.getAllByRole<HTMLInputElement>('checkbox');
const busy = (el: HTMLElement) => el.closest('.toggle-container')!.classList.contains('loading');
const list = vi.fn<() => Promise<ClientRoute[]>>();

async function show(rows: ClientRoute[]) {
	list.mockResolvedValue(rows);
	render(ClientRoutesTab, { props: { clientRoutes: rows, policyDevices: [], routingTunnels: [] } });
	await waitFor(() => expect(clientRoutesStore.peek().status).toBe('fresh'));
	list.mockClear();
}

beforeEach(() => {
	vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
	vi.stubGlobal('fetch', vi.fn(async () => Response.json({ data: await list() })));
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	vi.unstubAllGlobals();
});

it('роутер отказал — переключатель показывает сохранённое', async () => {
	await show([row('a')]);
	h.toggle.mockRejectedValue(new Error('занято'));
	await fireEvent.click(toggles()[0]);
	expect(h.toggle).toHaveBeenCalledExactlyOnceWith('a', false);
	await waitFor(() => expect(busy(toggles()[0])).toBe(false));
	expect(toggles()[0].checked).toBe(true);
});

it('ожидание держится до перечитанного списка, а не до ответа на правку', async () => {
	await show([row('a')]);
	h.toggle.mockResolvedValue(undefined);
	let answer = (_rows: ClientRoute[]) => {};
	list.mockImplementation(() => new Promise((resolve) => (answer = resolve)));
	await fireEvent.click(toggles()[0]);
	await waitFor(() => expect(list).toHaveBeenCalled());
	expect(busy(toggles()[0])).toBe(true);
	answer([{ ...row('a'), enabled: false }]);
	await waitFor(() => expect(busy(toggles()[0])).toBe(false));
});

it('два клиента подряд: ответ по одному не снимает ожидание у другого', async () => {
	const rows = [row('a'), row('b')];
	await show(rows);
	const answers = new Map<string, () => void>();
	h.toggle.mockImplementation((id: string) => new Promise<void>((resolve) => answers.set(id, resolve)));
	await fireEvent.click(toggles()[0]);
	await fireEvent.click(toggles()[1]);
	expect(toggles().map(busy)).toEqual([true, true]);
	answers.get('a')!();
	await waitFor(() => expect(toggles().map(busy)).toEqual([false, true]));
});
