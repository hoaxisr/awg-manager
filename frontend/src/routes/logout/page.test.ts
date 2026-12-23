// Выход: «Выйти» в панели и страница `/logout` вместе.
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';

const h = vi.hoisted(() => {
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
	return { goto: vi.fn(), after: undefined as undefined | (() => void), logout: vi.fn() };
});
vi.mock('$app/navigation', () => ({ goto: h.goto, afterNavigate: (fn: () => void) => (h.after = fn) }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/logout') }) };
});
vi.mock('$lib/stores/auth', async (orig) => {
	const real = await orig<typeof import('$lib/stores/auth')>();
	return { ...real, auth: { ...real.auth, logout: h.logout } };
});

import { m } from '$lib/i18n';
import { hasSecrets, secret } from '$lib/modules/terminal/prefs';
import { logoutRequest } from '$lib/stores/logoutRequest';
import AppDrawer from '$lib/components/layout/AppDrawer.svelte';
import Page from './+page.svelte';

const HOME = ['/', { replaceState: true, keepFocus: true }];

/** Нажать «Выйти»; перейти на `/logout` или остаться — дело страницы, с которой уходят. */
async function pressLogout() {
	render(AppDrawer, {
		props: { open: true, onClose() {}, authDisabled: false, currentVersion: '', isPreRelease: false, onOpenDonate() {} },
	});
	await fireEvent.click(screen.getByRole('button', { name: m.header_logout() }));
	expect(h.goto).toHaveBeenCalledExactlyOnceWith('/logout');
	h.goto.mockClear();
}

beforeEach(() => {
	h.goto.mockReset();
	h.logout.mockReset().mockResolvedValue(undefined);
	logoutRequest.pending = false;
	sessionStorage.clear();
});
afterEach(cleanup);

it('«Выйти» выводит, затем уходит с адреса', async () => {
	let done!: () => void;
	h.logout.mockReturnValue(new Promise<void>((resolve) => (done = resolve)));
	await pressLogout();
	render(Page);
	await tick();
	expect(h.logout).toHaveBeenCalledOnce();
	expect(h.goto).not.toHaveBeenCalled();
	done();
	await vi.waitFor(() => expect(h.goto).toHaveBeenCalledExactlyOnceWith(...HOME));
});

it('открытый адрес не выводит: прямой заход, вход с него, выключенный вход', async () => {
	render(Page);
	await tick();
	expect(h.goto).toHaveBeenCalledExactlyOnceWith(...HOME);
	expect(h.logout).not.toHaveBeenCalled();
});

it('«Выйти» забывает логин и пароль терминала, не дожидаясь роутера; открытый адрес — нет', async () => {
	await secret('login', sessionStorage, async () => 'root');
	await secret('password', sessionStorage, async () => 'p');
	const { unmount } = render(Page);
	await tick();
	expect(await secret('password', sessionStorage, async () => null)).toBe('p');
	unmount();
	h.goto.mockClear();

	h.logout.mockReturnValue(new Promise<void>(() => {}));
	await pressLogout();
	render(Page);
	await tick();
	expect(h.logout).toHaveBeenCalledOnce();
	expect(hasSecrets(sessionStorage)).toBe(false);
});

it('одно нажатие — один выход: вход с того же адреса снова не выводит', async () => {
	await pressLogout();
	const { unmount } = render(Page);
	await tick();
	h.after!();
	unmount();
	render(Page);
	await tick();
	expect(h.logout).toHaveBeenCalledOnce();
});

it('«Остаться» и обычный переход снимают просьбу', async () => {
	await pressLogout();
	h.after!();
	render(Page);
	await tick();
	expect(h.logout).not.toHaveBeenCalled();
});
