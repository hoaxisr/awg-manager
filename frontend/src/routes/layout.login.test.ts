// Настоящие корневой layout, оболочка, форма входа, сторы и поток; подменены fetch и EventSource.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => {
	// В jsdom нет matchMedia, а тема читает его при запуске.
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
	});
	return {
		core: vi.fn<(url: string, init?: RequestInit) => Promise<Response>>(),
		goto: vi.fn(),
		url: 'http://router/tunnels',
		after: [] as ((nav: { to: { url: URL } }) => void)[],
	};
});
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/tunnels') }) };
});
vi.mock('$app/state', () => ({ page: { get url() { return new URL(h.url); } } }));
vi.mock('$app/navigation', () => ({
	goto: h.goto,
	afterNavigate: (fn: (nav: { to: { url: URL } }) => void) => h.after.push(fn),
}));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
vi.stubGlobal('fetch', h.core);

/** Поток ядра: то, что от него нужно оболочке. */
class Source {
	static all: Source[] = [];
	readyState = 1;
	CLOSED = 2;
	closed = false;
	listeners = new Map<string, ((e: { data: string }) => void)[]>();
	constructor(public url: string) {
		Source.all.push(this);
	}
	addEventListener(name: string, fn: (e: { data: string }) => void) {
		this.listeners.set(name, [...(this.listeners.get(name) ?? []), fn]);
	}
	removeEventListener() {}
	emit(name: string, data: unknown = {}) {
		for (const fn of this.listeners.get(name) ?? []) fn({ data: JSON.stringify(data) });
	}
	close() {
		this.closed = true;
	}
}
vi.stubGlobal('EventSource', Source);

import { createRawSnippet, mount, unmount } from 'svelte';
import { version } from '$app/environment';
import { coreFetch } from '$lib/api/core';
import { m } from '$lib/i18n';
import { hasSecrets, secret } from '$lib/modules/terminal/prefs';
import { coreAuth } from '$lib/stores/coreAuth';
import { logoutIntent } from '$lib/stores/logoutIntent';
import Layout from './+layout.svelte';
import LogoutPage from './logout/+page.svelte';

const text = (t: string) => createRawSnippet(() => ({ render: () => `<p>${t}</p>` }));
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
const WHO = { login: 'admin', method: 'router' };
const OUT = { authenticated: false, methods: ['router'] };
const IN = { authenticated: true, who: WHO, methods: ['router'] };

const menu = () => screen.queryByRole('navigation', { name: 'Главная навигация' });
const password = () => screen.queryByLabelText(m.login_label_password());
const headerButtons = () => document.querySelectorAll('header button');
const calls = (url: string) => h.core.mock.calls.filter(([u]) => u === url);

let signedIn = false;
beforeEach(() => {
	signedIn = false;
	h.url = 'http://router/tunnels';
	h.after = [];
	logoutIntent.asked = false;
	sessionStorage.clear();
	h.goto.mockReset();
	h.core.mockReset().mockImplementation(async (url) => {
		if (url === '/api/auth/status') return json(signedIn ? IN : OUT);
		if (url === '/api/auth/login') return json(WHO);
		if (url === '/api/auth/logout') return new Response(null, { status: 204 });
		return json({ code: 'not_found', message: 'm' }, 404);
	});
	Source.all = [];
	history.replaceState(null, '', '/tunnels');
});
afterEach(async () => {
	await coreAuth.logout();
});

const open = () => render(Layout, { props: { children: text('страница') } });

async function signIn() {
	await coreAuth.login('admin', 'pw', 'router');
	await waitFor(() => expect(screen.getByText('страница')).toBeInTheDocument());
}

describe('вход на всю оболочку', () => {
	// Первый в файле: стор ещё не спрашивал ядро.
	it('layout_no_menu_until_login: ни меню, ни кнопок шапки, пока вход не подтверждён', async () => {
		let reply!: (r: Response) => void;
		h.core.mockImplementationOnce(() => new Promise((done) => (reply = done)));
		open();
		const bare = () => {
			expect(menu()).toBeNull();
			expect(headerButtons()).toHaveLength(0);
			expect(document.querySelector('header')).toHaveTextContent('AWG MANAGER');
			expect(screen.queryByText('страница')).toBeNull();
		};
		bare();
		reply(json(OUT));
		await waitFor(() => expect(password()).toBeInTheDocument());
		bare();
		expect(Source.all).toHaveLength(0);
		await signIn();
		expect(menu()).toBeInTheDocument();
		expect(headerButtons().length).toBeGreaterThan(0);
	});

	it('layout_login_in_place_keeps_url: форма на месте страницы, после входа тот же адрес', async () => {
		open();
		await waitFor(() => expect(password()).toBeInTheDocument());
		expect(calls('/api/auth/status')).toHaveLength(1);
		await fireEvent.input(screen.getByLabelText(m.login_label_login()), { target: { value: 'admin' } });
		await fireEvent.input(password()!, { target: { value: 'pw' } });
		await fireEvent.click(screen.getByRole('button', { name: m.login_submit() }));
		await waitFor(() => expect(screen.getByText('страница')).toBeInTheDocument());
		expect(password()).toBeNull();
		expect(location.pathname).toBe('/tunnels');
		expect(h.goto).not.toHaveBeenCalled();
		expect(calls('/api/auth/status')).toHaveLength(1);
	});

	it('конец сессии: форма вместо страницы и меню, поток закрыт, логин на месте', async () => {
		open();
		await waitFor(() => expect(password()).toBeInTheDocument());
		await signIn();
		h.core.mockResolvedValueOnce(json({ code: 'session_expired', message: 'm' }, 401));
		await coreFetch('/api/tunnels').catch(() => {});
		await waitFor(() => expect(password()).toBeInTheDocument());
		expect(screen.queryByText('страница')).toBeNull();
		expect(menu()).toBeNull();
		expect(screen.getByText(m.api_session_expired())).toBeInTheDocument();
		expect(Source.all.map((s) => s.closed)).toEqual([true]);
	});

	it('после входа — один поток /api/events, полоса связи перед <main>', async () => {
		signedIn = true;
		const view = open();
		await waitFor(() => expect(screen.getByText('страница')).toBeInTheDocument());
		expect(Source.all.map((s) => s.url)).toEqual(['/api/events']);
		const bars = document.querySelector('.shell-content > .bars')!;
		expect(bars.nextElementSibling).toBe(document.querySelector('main'));
		Source.all[0].emit('error');
		await waitFor(() => expect(bars).toHaveTextContent(m.link_lost()));
		expect(screen.getByText('страница')).toBeInTheDocument();
		view.unmount();
		expect(Source.all[0].closed).toBe(true);
	});

	it('версия в панели — из connected', async () => {
		signedIn = true;
		// Чужая версия без перезагрузки: она уже была.
		sessionStorage.setItem('awgm-reloaded-for', '9.9.9-rc1');
		expect(version).not.toBe('9.9.9-rc1');
		open();
		await waitFor(() => expect(screen.getByText('страница')).toBeInTheDocument());
		await fireEvent.click(screen.getByRole('button', { name: m.header_panel() }));
		expect(screen.queryByRole('button', { name: m.header_version() })).toBeNull();
		Source.all[0].emit('connected', { instanceId: 'a', version: '9.9.9-rc1' });
		await waitFor(() => expect(screen.getByRole('button', { name: m.header_version() })).toHaveTextContent('v9.9.9-rc1'));
		sessionStorage.clear();
	});

	/** Оболочка и кнопка настоящие, переходы — подменённые: `ask.cancel` — вопрос страницы отменил переход. */
	async function openSignedIn() {
		signedIn = true;
		const logoutPage = createRawSnippet(() => ({
			render: () => '<div></div>',
			setup: (target) => {
				const page = mount(LogoutPage, { target });
				return () => void unmount(page);
			},
		}));
		const view = open();
		const ask = { cancel: false };
		h.goto.mockImplementation(async (url: string) => {
			if (ask.cancel) return;
			await view.rerender({ children: url === '/logout' ? logoutPage : text('страница') });
			for (const fn of h.after) fn({ to: { url: new URL(url, 'http://router') } });
		});
		await waitFor(() => expect(screen.getByText('страница')).toBeInTheDocument());
		await secret('password', sessionStorage, async () => 'p');
		return ask;
	}

	async function pressLogout() {
		await fireEvent.click(screen.getByRole('button', { name: m.header_panel() }));
		await fireEvent.click(screen.getByRole('button', { name: m.header_logout() }));
	}

	it('layout_logout_posts_once: «Выйти» — один POST, новый вход не выводит', async () => {
		await openSignedIn();
		await pressLogout();
		await waitFor(() => expect(password()).toBeInTheDocument());
		await waitFor(() => expect(h.goto).toHaveBeenLastCalledWith('/', { replaceState: true, keepFocus: true }));
		expect(calls('/api/auth/logout')).toHaveLength(1);
		expect(calls('/api/auth/logout')[0][1]?.method).toBe('POST');
		await signIn();
		expect(calls('/api/auth/logout')).toHaveLength(1);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('страница с вопросом отменила переход и повторила его — выход состоялся', async () => {
		const ask = await openSignedIn();
		ask.cancel = true;
		await pressLogout();
		expect(calls('/api/auth/logout')).toHaveLength(0);
		ask.cancel = false;
		await h.goto('/logout');
		await waitFor(() => expect(password()).toBeInTheDocument());
		expect(calls('/api/auth/logout')).toHaveLength(1);
		expect(hasSecrets(sessionStorage)).toBe(false);
	});

	it('«Остаться», потом обычный переход — адрес /logout уже не выводит', async () => {
		const ask = await openSignedIn();
		ask.cancel = true;
		await pressLogout();
		ask.cancel = false;
		await h.goto('/routing');
		await h.goto('/logout');
		await waitFor(() => expect(h.goto).toHaveBeenLastCalledWith('/', { replaceState: true, keepFocus: true }));
		expect(calls('/api/auth/logout')).toHaveLength(0);
		expect(hasSecrets(sessionStorage)).toBe(true);
	});
});

describe('без входа', () => {
	it('форма ведёт к соглашению', async () => {
		open();
		await waitFor(() => expect(password()).toBeInTheDocument());
		expect(screen.getByRole('link', { name: m.login_terms_link() }).getAttribute('href')).toBe('/terms');
		expect(screen.getByText(m.login_hint_router())).toBeInTheDocument();
	});

	it('/terms показывает соглашение без формы и меню', async () => {
		h.url = 'http://router/terms';
		open();
		await waitFor(() => expect(calls('/api/auth/status')).toHaveLength(1));
		expect(screen.getByText('страница')).toBeInTheDocument();
		expect(password()).toBeNull();
		expect(menu()).toBeNull();
		expect(Source.all).toHaveLength(0);
	});

	it('другой адрес — форма, а не страница', async () => {
		h.url = 'http://router/terms-of-something';
		open();
		await waitFor(() => expect(password()).toBeInTheDocument());
		expect(screen.queryByText('страница')).toBeNull();
	});
});

describe('подтверждение адреса панели', () => {
	it('открывается без входа, а с сессией — всё равно без меню', async () => {
		h.url = 'http://router/listen/confirm';
		open();
		expect(screen.getByText('страница')).toBeInTheDocument();
		await coreAuth.login('admin', 'pw', 'router');
		expect(screen.getByText('страница')).toBeInTheDocument();
		expect(password()).toBeNull();
		expect(menu()).toBeNull();
		expect(headerButtons()).toHaveLength(0);
	});
});
