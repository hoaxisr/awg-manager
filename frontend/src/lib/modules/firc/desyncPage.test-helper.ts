// Подставной `fircd` и действия на странице обхода — общее для её тестов, вместе с подменами: импортировать раньше
// всего, что читает модуль. Обход открывается своим адресом, поэтому рисуется страница маршрута.
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import type { Writable } from 'svelte/store';
import { afterEach, vi, type Mock } from 'vitest';
import { m } from '$lib/i18n';
import type { FircStatus } from './api';
import Page from '../../../routes/(m-firc)/engine/firc/proxy/[id]/+page.svelte';
import { flush } from '$lib/test-utils/flush';
import { checkRes, fircStatus, live, memoryRow, tunnel, way } from './fixtures.test-helper';

const hoisted = vi.hoisted(() => ({
	getStatus: vi.fn(),
	get: vi.fn(),
	put: vi.fn(),
	post: vi.fn(),
	del: vi.fn(),
	page: undefined as Writable<{ params: { id: string } }> | undefined,
}));
export const h = hoisted;
vi.mock('./api', async (orig) => (await import('./fixtures.test-helper')).mockApi(orig, hoisted));
vi.mock('$app/stores', async () => (await import('./fixtures.test-helper')).mockPage(hoisted));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	localStorage.clear();
});

export const bypass = tunnel('d', { description: 'Обход', device: 'tunvless1', desync: true, desyncFallback: 'n' });
export const other = tunnel('n', { description: 'Нидерланды', device: 'tunvless0' });

/** Записи, без предпросмотра узлов: тот — чтение, хоть и `POST`. */
export const posted = (post: Mock) => post.mock.calls.filter(([path]) => path !== '/tunnels/preview');

/** `fircd`: чтения по путям, записи удаются. */
export function server(over: Record<string, unknown> = {}) {
	const data: Record<string, unknown> = {
		'/tunnels': { tunnels: [bypass, other] },
		'/tunnels/state': { tunnels: [live('d', { desyncKeys: 2 })] },
		'/tunnels/d/desync': { keys: [memoryRow('telegram.org', { wins: 48, losses: 1 }), memoryRow('telegra.ph', { wins: 0, via: 'fallback', at: 1 })], full: true },
		'/tunnels/d/desync?all=1': { keys: [memoryRow('all.example')] },
		'/strategies': { strategies: [way('golden:1', { parts: [{ kind: 'split' }] }), way('quic:1'), way('user:my', { name: 'my', text: 'MY', stats: { won: 2, tried: 3, names: ['a.com'] } })] },
		'/strategy-files': { files: [{ name: 'x.bin', size: 3, at: 1, usedBy: ['my'] }] },
		'/strategy-check': checkRes({ state: 'idle', id: 0 }),
		'/strategy-finds': { id: 0, site: '', set: '', found: [] },
		'/system/interfaces': { interfaces: [{ id: 'ppp0', role: 'wan' }] },
		'/groups': { groups: [] },
		...over,
	};
	h.get.mockImplementation(async (path: string) => data[path]);
	h.put.mockResolvedValue({});
	h.post.mockImplementation(async (path: string) => (path === '/strategy-check' ? { id: 7 } : { nodes: [] }));
	h.del.mockResolvedValue({});
	return data;
}

export async function open(status: FircStatus = fircStatus(), id = 'd') {
	h.getStatus.mockResolvedValue(status);
	h.page!.set({ params: { id } });
	render(Page);
	await flush();
}

export const click = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
export const type = async (label: string, value: string) => {
	await fireEvent.input(screen.getByLabelText(label), { target: { value } });
	await flush();
};
export const confirm = async (label: string) => {
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: label }));
	await flush();
};
export const openWays = (name: () => string) => click(m.m_firc_open_named({ name: name() }));
export const card = (id: string) => document.querySelector<HTMLElement>(`[data-card="${id}"]`)!;
