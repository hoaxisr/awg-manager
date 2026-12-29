// Обвязка тестов страницы группы: подменены только запросы, `fircd` держит одну правду — `h.server`.
// `vi.mock` поднимается лишь в самом тесте, поэтому здесь только замены, а не вызовы.
import { fireEvent, cleanup, render, screen, within } from '@testing-library/svelte';
import type { Component } from 'svelte';
import { afterEach, beforeEach, vi } from 'vitest';
import { m } from '$lib/i18n';
import { catalog, fircStatus, flush, group, list, rule, settingsRes } from './fixtures.test-helper';
import type { Group } from './groupTypes';

export const h = {
	status: vi.fn(),
	get: vi.fn(),
	post: vi.fn(),
	put: vi.fn(),
	patch: vi.fn(),
	sse: vi.fn(),
	goto: vi.fn(),
	close: vi.fn(),
	leave: null as null | ((nav: unknown) => void),
	server: [] as Group[],
};

export const apiMock = async (orig: () => Promise<unknown>) => ({
	...((await orig()) as typeof import('./api')),
	getStatus: h.status,
	v1: { get: h.get, post: h.post, put: h.put, patch: h.patch, sse: h.sse },
});
export const tunnelsMock = { list: async () => [{ name: 'Нидерланды', link: { kernel: 'nwg0', ndms: 'Wireguard0' } }] };
export const navigationMock = { goto: h.goto, beforeNavigate: (fn: (nav: unknown) => void) => (h.leave = fn), afterNavigate: vi.fn() };
export const storesMock = async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/firc/groups/a'), params: { id: 'a' } }) };
};

export const mine = () => h.server.find((g) => g.id === 'a')!;
export const video = (over: Partial<Group> = {}) =>
	group('a', {
		name: 'Видео',
		icon: 'video',
		interface: ['nwg0', 'nwg1'],
		active: 'nwg0',
		rules: [rule('ytimg.com'), rule('10.0.0.0/8', { type: 'subnet' })],
		lists: [list('l1', { url: 'https://x.example/geosite-youtube.srs', rulesTotal: 178 })],
		check: 'https://x.example/',
		interfaces: [
			{ name: 'nwg0', state: 'alive', since: 1, check: 'opens' },
			{ name: 'nwg1', state: 'alive', since: 1, check: 'unknown' },
		],
		...over,
	});

export const button = (name: string) => screen.queryByRole('button', { name });
export const press = async (el: Element | null) => {
	await fireEvent.click(el!);
	await flush();
};
export const menu = async (name: string) => {
	await press(button(name));
	return (item: string) => screen.queryByRole('menuitem', { name: item });
};
export const listMenu = () => menu(m.m_firc_list_actions({ name: 'YouTube' }));
export const choose = async (field: string, option: string, root: HTMLElement = document.body) => {
	await press(within(root).getByLabelText(field));
	await press(screen.getByRole('option', { name: new RegExp(`^${option}`) }));
};
export const card = (title: string) => screen.getByRole('region', { name: title });
export const save = () => press(button(m.common_save()));

/** Зовётся из теста со своей страницей: статический импорт отсюда обогнал бы замены. */
export function groupPage(Page: Component) {
	beforeEach(() => {
		h.close = vi.fn();
		h.sse.mockReturnValue(h.close);
		h.get.mockImplementation(async (path: string) => {
			if (path.startsWith('/groups/a/lists/l1/rules')) return { total: 1, matched: 1, rules: [{ id: 'q', type: 'namespace', rule: 'youtu.be', enable: true }] };
			if (path === '/groups/a/rules/ytimg.com') return mine().rules![0];
			if (path === '/groups/list/catalog') return catalog();
			if (path.startsWith('/groups')) return { groups: h.server };
			if (path === '/system/hosts') return { hosts: [{ name: 'Телевизор', ip: '10.0.0.2', mac: '', active: true }], peers: [] };
			if (path === '/system/settings') return settingsRes({ 'app.check.serviceInterval': 300 });
			return { interfaces: [{ id: 'nwg0', role: 'tunnel' }, { id: 'nwg1', role: 'tunnel' }, { id: 'nwg2', role: 'tunnel' }], tunnels: [], policies: [], strategies: [] };
		});
		h.put.mockImplementation(async (path: string, body: Partial<Group>) => {
			if (path.startsWith('/groups/a?')) h.server = h.server.map((g) => (g.id === 'a' ? { ...g, ...body } : g));
		});
		h.post.mockImplementation(async (path: string, body: Group) => {
			if (path.endsWith('/sync')) h.server = [{ ...mine(), lists: mine().lists!.map((l) => ({ ...l, sync: { state: 'queued' as const } })) }];
			else if (path.startsWith('/groups?')) h.server = [...h.server, { ...body, id: 'copy' }];
			return h.server.at(-1);
		});
	});
	afterEach(() => {
		cleanup();
		vi.resetAllMocks();
	});
	return {
		/** Ещё раз открыть страницу на том, что уже есть у `fircd`. */
		show: async () => {
			render(Page);
			await flush();
		},
		open: async (over: Partial<Group> = {}, status = fircStatus()) => {
			h.server = [video(over)];
			h.status.mockResolvedValue(status);
			render(Page);
			await flush();
		},
	};
}
