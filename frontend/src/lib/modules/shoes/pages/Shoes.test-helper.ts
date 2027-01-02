// Страница целиком для тестов: запросы — подменой, стор и компоненты — настоящие. Импортировать первым: здесь подмены.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, expect, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { ShoesPage, type Model } from '$lib/modules/shoes';
import { members, model, rule, shoesState } from '$lib/modules/shoes/fixtures.test-helper';

export interface Nav {
	willUnload: boolean;
	type: string;
	delta?: number;
	from: { route: { id: string } };
	to: { route: { id: string }; url: URL } | null;
	cancel: () => void;
}
const h = vi.hoisted(() => ({
	getState: vi.fn(),
	getModel: vi.fn(),
	putModel: vi.fn(),
	getNodes: vi.fn(),
	listTunnels: vi.fn(),
	select: vi.fn(),
	enable: vi.fn(),
	disable: vi.fn(),
	goto: vi.fn(),
	leave: undefined as undefined | ((nav: unknown) => void),
}));
const listProxies = vi.hoisted(() => vi.fn());
vi.mock('$lib/modules/shoes/proxy/api', async (orig) => ({ ...(await orig<typeof import('$lib/modules/shoes/proxy/api')>()), listProxies }));
vi.mock('$lib/modules/shoes/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/shoes/api')>()),
	getState: h.getState,
	getModel: h.getModel,
	putModel: h.putModel,
	getNodes: h.getNodes,
	listTunnels: h.listTunnels,
	select: h.select,
	enable: h.enable,
	disable: h.disable,
}));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: (fn: (nav: unknown) => void) => (h.leave = fn) }));
vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/shoes') }) };
});

import Page from './Shoes.svelte';
import { page as location$ } from '$app/stores';
import type { Writable } from 'svelte/store';

export { h, listProxies, address };

export const mount = () => render(Page);

export const HOME = 'http://localhost/engine/shoes';
/** Адресная строка: переходы по своей странице меняют её, как в браузере. */
const address = location$ as unknown as Writable<{ url: URL }>;
export let here = new URL(HOME);
export const goTo = (to: string | URL) => address.set({ url: (here = new URL(to, HOME)) });
/** Переход, каким его видит страница: остановленный вопросом не случается. Возвращает, остановлен ли. */
export function navigate(to: string | URL, changes: { type?: string; delta?: number } = {}): boolean {
	const url = new URL(to, HOME);
	let stopped = false;
	h.leave?.({
		willUnload: false,
		type: 'link',
		from: { route: { id: here.pathname }, url: here },
		to: { route: { id: url.pathname }, url },
		cancel: () => (stopped = true),
		...changes,
	});
	if (!stopped) goTo(url);
	return stopped;
}

export const OFF = shoesState({ running: false, ready: false, right: { held: false, holder: null, lock: null, error: null } });
export const A = model({ rules: [rule({ domainSuffixes: ['a.example'] }), rule({ domainSuffixes: ['b.example'] })] });
export const B = model({ rules: [rule({ domainSuffixes: ['foreign.example'] })] });

export async function flush() {
	for (let i = 0; i < 30; i++) await tick();
}
export async function open(state = OFF, saved: Model = A) {
	h.getState.mockResolvedValue(state);
	h.getModel.mockResolvedValue(saved);
	const r = mount();
	await flush();
	return r;
}
export const button = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });
export const press = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
export const edit = () => press('Правило 1: ниже');
/** Закладка: у имени — счётчик или то, что на ней не так. */
export const chip = (name: string) => screen.getByRole('button', { name: new RegExp(`^${name}( |$)`) });
export const tab = async (name: string) => {
	await fireEvent.click(chip(name));
	await flush();
};
export const group = (title: string) => `Изменить группу «${title}»`;
export const note = () => screen.queryByText(m.m_shoes_save_note());

/** Чистая страница перед каждым тестом и без чужих правок после. */
export function reset(): void {
	beforeEach(() => {
		for (const fn of Object.values(h)) if (vi.isMockFunction(fn)) fn.mockReset();
		h.getNodes.mockResolvedValue({ tunnels: [], proxies: [], groups: [] });
		h.listTunnels.mockResolvedValue([]);
		listProxies.mockReset().mockResolvedValue([]);
		h.putModel.mockResolvedValue(undefined);
		h.select.mockResolvedValue(undefined);
		h.leave = undefined;
		// Как kit: `beforeNavigate` — не сразу, а когда всё изменённое в обработчике уже дошло до компонентов.
		h.goto.mockImplementation(async (to: string | URL) => {
			await tick();
			navigate(to, { type: 'goto' });
		});
		goTo(HOME);
	});
	afterEach(() => {
		cleanup();
		// Правки переживают снятую страницу — и достались бы следующему тесту.
		const left = new ShoesPage();
		const stop = left.start();
		left.cancel();
		stop();
	});
}
