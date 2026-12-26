// Выход: страница `/logout`.
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, render } from '@testing-library/svelte';
import { tick } from 'svelte';

const h = vi.hoisted(() => ({ goto: vi.fn(), logout: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/stores/coreAuth', () => ({ coreAuth: { logout: h.logout } }));

import { m } from '$lib/i18n';
import { hasSecrets, secret } from '$lib/modules/terminal/prefs';
import { logoutIntent } from '$lib/stores/logoutIntent';
import { notifications } from '$lib/stores/notifications';
import { get } from 'svelte/store';
import Page from './+page.svelte';

const HOME = ['/', { replaceState: true, keepFocus: true }];

async function open(asked = false) {
	logoutIntent.asked = asked;
	render(Page);
	await tick();
}

beforeEach(() => {
	h.goto.mockReset();
	h.logout.mockReset().mockResolvedValue(undefined);
	notifications.clearAll();
	sessionStorage.clear();
});
afterEach(cleanup);

it('«Выйти» выводит, затем уходит с адреса', async () => {
	let done!: () => void;
	h.logout.mockReturnValue(new Promise<void>((resolve) => (done = resolve)));
	await open(true);
	expect(h.logout).toHaveBeenCalledOnce();
	expect(h.goto).not.toHaveBeenCalled();
	done();
	await vi.waitFor(() => expect(h.goto).toHaveBeenCalledExactlyOnceWith(...HOME));
});

it('открытый адрес не выводит: прямой заход и вход с него', async () => {
	await open();
	expect(h.goto).toHaveBeenCalledExactlyOnceWith(...HOME);
	expect(h.logout).not.toHaveBeenCalled();
});

it('«Выйти» забывает логин и пароль терминала, не дожидаясь роутера; открытый адрес — нет', async () => {
	await secret('login', sessionStorage, async () => 'root');
	await secret('password', sessionStorage, async () => 'p');
	await open();
	expect(await secret('password', sessionStorage, async () => null)).toBe('p');
	cleanup();

	h.logout.mockReturnValue(new Promise<void>(() => {}));
	await open(true);
	expect(hasSecrets(sessionStorage)).toBe(false);
});

it('отказ выхода виден: сессия на роутере осталась', async () => {
	h.logout.mockRejectedValue(new TypeError('Failed to fetch'));
	await open(true);
	await vi.waitFor(() => expect(h.goto).toHaveBeenCalledExactlyOnceWith(...HOME));
	expect(get(notifications).map((n) => n.message)).toEqual([expect.stringContaining(m.logout_failed())]);
});

it('просьба тратится на один выход: повторное открытие адреса не выводит', async () => {
	await open(true);
	cleanup();
	render(Page);
	await tick();
	expect(h.logout).toHaveBeenCalledOnce();
});
