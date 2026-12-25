// Настоящие корневой layout, оболочка, CoreLogin и стор: меню видно всегда, кроме формы входа ядра.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';

const h = await vi.hoisted(async () => {
	const { readable } = await import('svelte/store');
	// В jsdom нет matchMedia, а тема читает его при запуске.
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
	});
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return {
		readable,
		api: new Proxy(fns, { get: (t, name: string) => (t[name] ??= vi.fn(async () => [])) }),
		connect: vi.fn(),
		disconnect: vi.fn(),
		core: vi.fn<(url: string) => Promise<Response>>(),
	};
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/api/events', () => ({
	connectSSE: () => {
		h.connect();
		return h.disconnect;
	},
}));
vi.mock('$lib/stores/auth', () => ({
	auth: { ...h.readable({ authDisabled: false }), checkStatus: async () => {}, logout: async () => {} },
	isAuthenticated: h.readable(true),
	isLoading: h.readable(false),
}));
vi.mock('$app/stores', () => ({ page: h.readable({ url: new URL('http://router/hello') }) }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), afterNavigate: () => {} }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
vi.stubGlobal('fetch', h.core);
const nativeEventSource = globalThis.EventSource;

import { createRawSnippet, mount, tick, unmount } from 'svelte';
import { coreFetch } from '$lib/api/core';
import CoreLogin from '$lib/components/CoreLogin.svelte';
import { m } from '$lib/i18n';
import { coreAuth } from '$lib/stores/coreAuth';
import Layout from './+layout.svelte';

const text = (t: string) => createRawSnippet(() => ({ render: () => `<p>${t}</p>` }));
/** Страница модуля под входом ядра. */
const modulePage = () =>
	createRawSnippet(() => ({
		render: () => '<div></div>',
		setup: (target) => {
			const c = mount(CoreLogin, { target, props: { children: text('модуль') } });
			return () => void unmount(c);
		},
	}));

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
const OUT = { authenticated: false, methods: ['router'] };
const IN = { authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router'] };

const menu = () => screen.queryByRole('navigation', { name: 'Главная навигация' });
const form = () => screen.queryByLabelText(m.login_label_password());

function expectMenu() {
	expect(menu()).toBeInTheDocument();
	expect(screen.getByRole('button', { name: m.header_menu() })).toBeInTheDocument();
	expect(screen.getByRole('button', { name: m.header_panel() })).toBeInTheDocument();
}

function expectBareHeader() {
	expect(form()).toBeInTheDocument();
	expect(menu()).toBeNull();
	// Колокольчик, шестерёнка и кнопка мобильного меню: в шапке осталась одна надпись.
	const header = document.querySelector('header')!;
	expect(header.querySelectorAll('button')).toHaveLength(0);
	expect(header).toHaveTextContent('AWG MANAGER');
	// Вид, а не вход 2.x: поток событий жив.
	expect(h.connect).toHaveBeenCalledOnce();
	expect(h.disconnect).not.toHaveBeenCalled();
}

async function openWithForm() {
	h.core.mockImplementation(async () => json(OUT));
	const r = render(Layout, { props: { children: modulePage() } });
	await waitFor(() => expect(form()).toBeInTheDocument());
	await tick();
	return r;
}

beforeEach(() => {
	for (const fn of [h.core, h.connect, h.disconnect]) fn.mockReset();
});
afterEach(async () => {
	// Не unstubAllGlobals: снял бы и общие fetch с ResizeObserver.
	vi.unstubAllEnvs();
	vi.stubGlobal('EventSource', nativeEventSource);
	h.core.mockImplementation(async () => new Response(null, { status: 204 }));
	await coreAuth.logout();
});

describe('оболочка и форма входа ядра', () => {
	// Первый в файле: стор ещё не спрашивал ядро.
	it('пока ядро не ответило, меню на месте; у вошедшего оно и не пропадало', async () => {
		let reply!: (r: Response) => void;
		h.core.mockImplementation((url) => (url === '/api/auth/status' ? new Promise((done) => (reply = done)) : Promise.resolve(json({}))));
		render(Layout, { props: { children: modulePage() } });
		let hidden = false;
		const watch = new MutationObserver(() => (hidden ||= menu() === null));
		watch.observe(document.body, { childList: true, subtree: true });
		await tick();
		expectMenu();
		expect(form()).toBeNull();
		reply(json(IN));
		await waitFor(() => expect(screen.getByText('модуль')).toBeInTheDocument());
		expectMenu();
		expect(hidden).toBe(false);
		watch.disconnect();
	});

	it('форма: только шапка с надписью', async () => {
		await openWithForm();
		expectBareHeader();
	});

	it('способы входа неизвестны: шапка тоже без меню', async () => {
		h.core.mockImplementation(async () => json({ authenticated: false, methods: [] }));
		render(Layout, { props: { children: modulePage() } });
		await waitFor(() => expect(screen.getByRole('button', { name: m.common_retry() })).toBeInTheDocument());
		await tick();
		expect(menu()).toBeNull();
		expect(document.querySelectorAll('header button')).toHaveLength(0);
	});

	it('панель 2.x без ядра: у вошедшего страница и меню на месте', async () => {
		h.core.mockImplementation(async () => json({ authenticated: true, login: 'admin', expiresIn: 3600 }));
		render(Layout, { props: { children: modulePage() } });
		await waitFor(() => expect(screen.getByText('модуль')).toBeInTheDocument());
		await tick();
		expectMenu();
	});

	it('вход возвращает меню, потеря сессии убирает его вместе со страницей', async () => {
		await openWithForm();
		h.core.mockResolvedValueOnce(json({ login: 'admin', method: 'router' }));
		await coreAuth.login('admin', 'pw', 'router');
		await waitFor(() => expect(screen.getByText('модуль')).toBeInTheDocument());
		expectMenu();

		h.core.mockResolvedValueOnce(json({ code: 'session_expired', message: 'm' }, 401));
		await coreFetch('/api/m/hello/note').catch(() => {});
		await waitFor(() => expect(form()).toBeInTheDocument());
		expect(screen.queryByText('модуль')).toBeNull();
		expectBareHeader();
	});

	it('уход со страницы с формой на страницу 2.x возвращает меню', async () => {
		const { rerender } = await openWithForm();
		await rerender({ children: text('туннели') });
		expect(screen.getByText('туннели')).toBeInTheDocument();
		expectMenu();
	});

	it('переход между страницами модулей: форма и меню не возвращаются', async () => {
		const { rerender } = await openWithForm();
		await rerender({ children: modulePage() });
		expectBareHeader();
	});

	it('поток событий ядра: с флагом — после входа, закрывается вместе с оболочкой', async () => {
		vi.stubEnv('VITE_CORE_TARGET', 'http://127.0.0.1:8090');
		const close = vi.fn();
		const source = vi.fn(function () {
			return { addEventListener: () => {}, close, readyState: 1, CLOSED: 2 };
		});
		vi.stubGlobal('EventSource', source);
		const { unmount: leave } = await openWithForm();
		expect(source).not.toHaveBeenCalled();
		h.core.mockResolvedValueOnce(json({ login: 'admin', method: 'router' }));
		await coreAuth.login('admin', 'pw', 'router');
		expect(source.mock.calls).toEqual([['/_core/api/events']]);
		expect(close).not.toHaveBeenCalled();
		leave();
		expect(close).toHaveBeenCalledOnce();
	});
});
