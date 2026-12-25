// Форма входа ядра вокруг страницы: настоящие стор и транспорт, подменён только fetch.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { createRawSnippet, tick, type Component, type Snippet } from 'svelte';
import { get } from 'svelte/store';
import { coreFetch } from '$lib/api/core';
import { locale, m } from '$lib/i18n';
import { coreAuth } from '$lib/stores/coreAuth';
import CoreLogin from './CoreLogin.svelte';

const fetchMock = vi.fn();
const children = createRawSnippet(() => ({ render: () => '<p>страница модуля</p>' }));

const response = (status: number, body?: unknown) => new Response(body === undefined ? null : JSON.stringify(body), { status });
const answer = (status: number, body?: unknown) => fetchMock.mockResolvedValueOnce(response(status, body));

const IN = { authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router', 'entware'] };

const page = () => screen.queryByText('страница модуля');
const login = () => screen.getByLabelText<HTMLInputElement>(m.login_label_login());
const password = () => screen.getByLabelText<HTMLInputElement>(m.login_label_password());
const submit = () => screen.getByRole('button', { name: m.login_submit() });
const choice = () => screen.queryByRole('group', { name: m.login_method_aria() });

/** Форма после ответа ядра; способы от прошлого теста уже сменились. */
async function form(methods = ['router']) {
	answer(200, { authenticated: false, methods });
	render(CoreLogin, { children });
	await waitFor(() => expect(get(coreAuth).methods).toEqual(methods));
	await tick();
}

async function enter() {
	await fireEvent.input(login(), { target: { value: 'admin' } });
	await fireEvent.input(password(), { target: { value: 's3cret' } });
	await fireEvent.click(submit());
}

const sent = () => JSON.parse(fetchMock.mock.calls.at(-1)![1].body);

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});
afterEach(async () => {
	answer(204);
	await coreAuth.logout();
	fetchMock.mockReset();
	vi.unstubAllGlobals();
	locale.set('ru');
	localStorage.clear();
});

describe('CoreLogin', () => {
	// Первый в файле: стор ещё не спрашивал ядро.
	it('shows neither the page nor the form before the first answer', async () => {
		let reply!: (r: Response) => void;
		fetchMock.mockReturnValueOnce(new Promise((done) => (reply = done)));
		render(CoreLogin, { children });
		expect(page()).toBeNull();
		expect(screen.queryByRole('textbox')).toBeNull();
		reply(response(200, IN));
		await waitFor(() => expect(page()).toBeInTheDocument());
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/api/auth/status']);
	});

	it('shows the page only when authenticated', async () => {
		await form();
		expect(page()).toBeNull();
		expect(login()).toHaveFocus();
		answer(200, { login: 'admin', method: 'router' });
		await enter();
		await waitFor(() => expect(page()).toBeInTheDocument());
		expect(screen.queryByLabelText(m.login_label_password())).toBeNull();
	});

	it('shows method choice only with two methods', async () => {
		localStorage.setItem('awgm-login-method', 'entware');
		await form(['router']);
		expect(choice()).toBeNull();
		answer(401, { code: 'auth_failed', message: 'm' });
		await enter();
		// Выбранного раньше способа на этом роутере нет.
		expect(sent()).toEqual({ login: 'admin', password: 's3cret', method: 'router' });
	});

	it('sends the chosen method', async () => {
		await form(['router', 'entware']);
		expect(choice()).toBeInTheDocument();
		expect(login()).toHaveAttribute('placeholder', 'Обычно admin');
		await fireEvent.click(screen.getByRole('button', { name: 'Entware' }));
		expect(login()).toHaveAttribute('placeholder', 'Обычно root');
		answer(401, { code: 'auth_failed', message: 'm' });
		await enter();
		expect(sent().method).toBe('entware');
	});

	it.each<[number, Record<string, unknown>, string]>([
		[401, { code: 'auth_failed', message: 'core' }, 'Неверный логин или пароль'],
		[403, { code: 'weak_password', message: 'core' }, 'Пароль по умолчанию: задайте свой командой passwd'],
		[429, { code: 'too_many_attempts', message: 'core', details: { retryAfter: 42 } }, 'Слишком много попыток, повторите через 42 с'],
		[503, { code: 'router_unavailable', message: 'core' }, 'Роутер не смог проверить пароль'],
		[503, { code: 'router_unavailable', message: 'core', details: { reason: 'lockout_policy' } }, 'Порог блокировки входа на роутере слишком низкий: увеличьте его в настройках роутера'],
		[503, { code: 'router_unavailable', message: 'core', details: { reason: 'something_new' } }, 'Роутер не смог проверить пароль'],
		[503, { code: 'entware_unavailable', message: 'core' }, 'Учётные записи Entware недоступны'],
		[503, { code: 'unavailable', message: 'core' }, 'Панель запускается или останавливается, повторите чуть позже'],
		[403, { code: 'forbidden', message: 'core' }, 'Панель не приняла запрос на вход'],
		[403, { code: 'forbidden', message: 'core', details: { reason: 'host' } }, 'Откройте панель по адресу роутера'],
		[403, { code: 'forbidden', message: 'core', details: { reason: 'cross_site' } }, 'Запрос пришёл с чужой страницы: откройте панель по адресу роутера'],
		[403, { code: 'forbidden', message: 'core', details: { reason: 'no_origin' } }, 'Браузер не сообщил, с какой страницы вход: обновите страницу или откройте панель в другом браузере'],
		[403, { code: 'forbidden', message: 'core', details: { reason: 'something_new' } }, 'Панель не приняла запрос на вход'],
		[400, { code: 'invalid_body', message: 'core' }, 'Логин или пароль слишком длинный'],
		[418, { code: 'something_new', message: 'core сам знает' }, 'core сам знает'],
	])('maps each code to its text: %i %o', async (status, body, text) => {
		await form();
		answer(status, body);
		await enter();
		expect((await screen.findByRole('alert')).textContent).toBe(text);
		await fireEvent.input(password(), { target: { value: 'x' } });
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('clears password after submit', async () => {
		await form();
		let reply!: (r: Response) => void;
		fetchMock.mockReturnValueOnce(new Promise((done) => (reply = done)));
		await enter();
		expect(password()).toHaveValue('s3cret');
		expect(password()).toBeDisabled();
		reply(response(401, { code: 'auth_failed', message: 'm' }));
		await waitFor(() => expect(password()).toHaveFocus());
		expect(password()).toHaveValue('');
		expect(login()).toHaveValue('admin');
	});

	it('expired session: the form with the reason, no password left from the last login', async () => {
		await form();
		answer(200, { login: 'admin', method: 'router' });
		await enter();
		await waitFor(() => expect(page()).toBeInTheDocument());

		answer(401, { code: 'session_expired', message: 'm' });
		await coreFetch('/api/m/hello/note').catch(() => {});
		// Фокус уходит в поле — причину скринридер читает вместе с ним.
		await waitFor(() => expect(password()).toHaveAccessibleDescription(m.api_session_expired()));
		expect(login()).toHaveAccessibleDescription(m.api_session_expired());
		expect(page()).toBeNull();
		expect(password()).toHaveValue('');
		// Логин уже заполнен.
		expect(login()).toHaveValue('admin');
		expect(password()).toHaveFocus();
	});

	it('auth_required: the form without a reason', async () => {
		answer(200, IN);
		render(CoreLogin, { children });
		await waitFor(() => expect(page()).toBeInTheDocument());
		answer(401, { code: 'auth_required', message: 'm' });
		await coreFetch('/api/m/hello/note').catch(() => {});
		await waitFor(() => expect(login()).toBeInTheDocument());
		expect(login()).not.toHaveAccessibleDescription();
		expect(screen.queryByText(m.api_session_expired())).toBeNull();
	});

	it('shown error follows the language', async () => {
		await form();
		answer(401, { code: 'auth_failed', message: 'core' });
		await enter();
		expect((await screen.findByRole('alert')).textContent).toBe('Неверный логин или пароль');
		locale.set('en');
		await tick();
		expect(screen.getByRole('alert').textContent).toBe('Wrong username or password');
	});

	it('language is chosen on the form', async () => {
		await form();
		expect(screen.getByRole('group', { name: 'Язык интерфейса' })).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'Русский' })).toHaveAttribute('aria-pressed', 'true');
		await fireEvent.input(login(), { target: { value: 'admin' } });
		await fireEvent.click(screen.getByRole('button', { name: 'English' }));
		expect(localStorage.getItem('awg-manager-locale')).toBe('en');
		expect(screen.getByRole('button', { name: 'Sign in' })).toBeInTheDocument();
		expect(screen.getByLabelText('Username')).toHaveValue('admin');
	});

	it('failed check of a signed-in user does not surface after the session ends', async () => {
		answer(200, IN);
		await coreAuth.check();
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		render(CoreLogin, { children });
		expect(page()).toBeInTheDocument();
		await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
		await tick();
		answer(401, { code: 'session_expired', message: 'm' });
		await coreFetch('/api/m/hello/note').catch(() => {});
		expect(await screen.findByText(m.api_session_expired())).toBeInTheDocument();
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('способы входа неизвестны', () => {
	const retry = () => screen.getByRole('button', { name: m.common_retry() });

	// Стор — как у новой вкладки: способов ядро ещё не называло.
	beforeEach(async () => {
		answer(200, { authenticated: false, methods: [] });
		await coreAuth.check();
		fetchMock.mockClear();
	});

	it.each<[string, () => Promise<Response>, string]>([
		['503', async () => response(503, { code: 'unavailable', message: 'ядро запускается' }), 'Панель запускается или останавливается, повторите чуть позже'],
		['нет сети', () => Promise.reject(new TypeError('Failed to fetch')), 'Панель не отвечает'],
		['ответ панели 2.x', async () => response(200, { authenticated: false }), 'Панель ответила не так, как ожидалось'],
	])('reason and a retry button instead of the fields: %s', async (_, reply, text) => {
		fetchMock.mockImplementationOnce(reply);
		render(CoreLogin, { children });
		expect((await screen.findByRole('alert')).textContent).toBe(text);
		expect(retry()).toBeEnabled();
		expect(document.querySelector('input')).toBeNull();
		expect(screen.getByRole('button', { name: 'English' })).toBeInTheDocument();
		expect(page()).toBeNull();
	});

	it('does not ask again by itself', async () => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'setInterval'] });
		try {
			fetchMock.mockImplementation(() => Promise.reject(new TypeError('Failed to fetch')));
			render(CoreLogin, { children });
			await vi.advanceTimersByTimeAsync(600_000);
			expect(screen.getByRole('alert')).toBeInTheDocument();
			expect(fetchMock).toHaveBeenCalledOnce();
		} finally {
			vi.useRealTimers();
			fetchMock.mockReset();
		}
	});

	async function refused() {
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		render(CoreLogin, { children });
		await screen.findByRole('alert');
	}

	it('retry with a live session opens the page', async () => {
		await refused();
		answer(200, IN);
		await fireEvent.click(retry());
		await waitFor(() => expect(page()).toBeInTheDocument());
	});

	it('retry without a session opens the usual form', async () => {
		await refused();
		answer(200, { authenticated: false, methods: ['router', 'entware'] });
		await fireEvent.click(retry());
		await waitFor(() => expect(login()).toHaveFocus());
		expect(choice()).toBeInTheDocument();
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('страницы модулей', () => {
	const layouts = import.meta.glob<{ default: Component<{ children: Snippet }> }>('../../routes/*/+layout.svelte');
	const groups = new Set(Object.keys(import.meta.glob('../../routes/*/**/+page.svelte')).flatMap((path) => /routes\/\((m-\w+)\)\//.exec(path)?.[1] ?? []));

	it('groups are found', () => {
		expect([...groups]).toEqual(expect.arrayContaining(['m-hello', 'm-terminal']));
	});

	it.each([...groups])('are behind the login: %s', async (group) => {
		const { default: Layout } = await layouts[`../../routes/(${group})/+layout.svelte`]();
		answer(200, IN);
		render(Layout, { children });
		await waitFor(() => expect(page()).toBeInTheDocument());
		answer(401, { code: 'session_expired', message: 'm' });
		await coreFetch('/api/m/hello/note').catch(() => {});
		await waitFor(() => expect(login()).toBeInTheDocument());
		expect(page()).toBeNull();
	});
});
