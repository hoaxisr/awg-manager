import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

const fetchMock = vi.fn();
let coreFetch: typeof import('$lib/api/core').coreFetch;
let coreAuth: typeof import('./coreAuth').coreAuth;

// Каждому тесту — свежая вкладка: стор и слушатели транспорта с нуля.
beforeEach(async () => {
	vi.stubGlobal('fetch', fetchMock);
	vi.resetModules();
	({ coreFetch } = await import('$lib/api/core'));
	({ coreAuth } = await import('./coreAuth'));
});
afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
});

function answer(status: number, body?: unknown) {
	fetchMock.mockResolvedValueOnce(new Response(body === undefined ? null : JSON.stringify(body), { status }));
}

const failure = (p: Promise<unknown>) =>
	p.then(
		() => expect.unreachable('ожидался отказ'),
		(e: unknown) => e,
	);

// Формы — из тестов ядра (rust/crates/awgm-core/src/auth/access.rs).
const OUT = { authenticated: false, methods: ['router', 'entware'] };
const IN = { authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router', 'entware'] };

async function signedIn() {
	answer(200, IN);
	await coreAuth.check();
	expect(get(coreAuth).authenticated).toBe(true);
}

describe('coreAuth', () => {
	it('status → authenticated', async () => {
		expect(get(coreAuth).checked).toBe(false);
		answer(200, OUT);
		expect(await coreAuth.check()).toBe(false);
		expect(get(coreAuth)).toEqual({ checked: true, authenticated: false, login: null, method: null, methods: ['router', 'entware'], lost: null });

		answer(200, IN);
		expect(await coreAuth.check()).toBe(true);
		expect(get(coreAuth)).toEqual({ checked: true, authenticated: true, login: 'admin', method: 'router', methods: ['router', 'entware'], lost: null });
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/api/auth/status', '/api/auth/status']);
	});

	it('ответ check, отправленный до выхода, не возвращает вход', async () => {
		await signedIn();
		let reply!: (r: Response) => void;
		fetchMock.mockReturnValueOnce(new Promise<Response>((done) => (reply = done)));
		const late = coreAuth.check();
		answer(204);
		await coreAuth.logout();
		reply(new Response(JSON.stringify(IN)));
		expect(await late).toBe(false);
		expect(get(coreAuth).authenticated).toBe(false);
	});

	it('has no dev bypass', async () => {
		vi.stubEnv('DEV', true);
		answer(200, OUT);
		await coreAuth.check();
		expect(fetchMock).toHaveBeenCalledTimes(1);
		expect(get(coreAuth).authenticated).toBe(false);
	});

	it('login success sets user', async () => {
		answer(200, { login: 'root', method: 'entware' });
		await coreAuth.login('root', 'pw', 'entware');
		expect(get(coreAuth)).toMatchObject({ authenticated: true, login: 'root', method: 'entware' });
		const [url, init] = fetchMock.mock.calls[0];
		expect([url, init.method]).toEqual(['/api/auth/login', 'POST']);
		expect(JSON.parse(init.body)).toEqual({ login: 'root', password: 'pw', method: 'entware' });
	});

	it('login failure exposes code and details', async () => {
		answer(429, { code: 'too_many_attempts', message: 'm', details: { retryAfter: 42 } });
		const err = await failure(coreAuth.login('admin', 'x', 'router'));
		expect(err).toMatchObject({ code: 'too_many_attempts', details: { retryAfter: 42 } });
		expect(get(coreAuth).authenticated).toBe(false);
	});

	it.each(['session_expired', 'auth_required'])('reacts to onAuthLoss: %s', async (code) => {
		await signedIn();
		answer(401, { code, message: 'm' });
		await failure(coreFetch('/api/m/hello/note'));
		expect(get(coreAuth)).toMatchObject({ authenticated: false, login: null, method: null, lost: code });

		// Новый вход причину снимает.
		answer(200, { login: 'admin', method: 'router' });
		await coreAuth.login('admin', 'pw', 'router');
		expect(get(coreAuth).lost).toBeNull();
	});

	it('late 401 does not replace the reason', async () => {
		await signedIn();
		for (const code of ['session_expired', 'auth_required']) {
			answer(401, { code, message: 'm' });
			await failure(coreFetch('/api/m/hello/note'));
		}
		expect(get(coreAuth).lost).toBe('session_expired');
	});

	it('late answers of the previous session do not end the new one', async () => {
		await signedIn();
		const late: ((r: Response) => void)[] = [];
		for (let i = 0; i < 2; i++) fetchMock.mockReturnValueOnce(new Promise((done) => late.push(done)));
		const note = failure(coreFetch('/api/m/hello/note'));
		const status = coreAuth.check();
		answer(401, { code: 'session_expired', message: 'm' });
		await failure(coreFetch('/api/m/hello/note'));
		answer(200, { login: 'admin', method: 'router' });
		await coreAuth.login('admin', 'pw', 'router');

		late[0](new Response(JSON.stringify({ code: 'session_expired', message: 'm' }), { status: 401 }));
		expect(await note).toMatchObject({ code: 'session_expired' });
		expect(get(coreAuth)).toMatchObject({ authenticated: true, lost: null });
		late[1](new Response(JSON.stringify(OUT), { status: 200 }));
		expect(await status).toBe(true);
		expect(get(coreAuth)).toMatchObject({ authenticated: true, lost: null });

		// Запрос, отправленный уже в новой сессии, действует как всегда.
		answer(401, { code: 'session_expired', message: 'm' });
		await failure(coreFetch('/api/m/hello/note'));
		expect(get(coreAuth).authenticated).toBe(false);
	});

	it('status without methods is not an answer of the core', async () => {
		// Тело Go 2.x (internal/api/auth.go).
		answer(200, { authenticated: false });
		expect(await failure(coreAuth.check())).toMatchObject({ name: 'ApiError', code: 'bad_response' });
		expect(get(coreAuth)).toMatchObject({ checked: true, authenticated: false, methods: [] });
	});

	it('signed in to 2.x: no methods, the known ones stay', async () => {
		// Тело Go 2.x для вошедшего (internal/api/auth.go).
		const go = { authenticated: true, login: 'admin', expiresIn: 3600 };
		answer(200, go);
		expect(await coreAuth.check()).toBe(true);
		expect(get(coreAuth)).toMatchObject({ checked: true, authenticated: true, methods: [] });

		await signedIn();
		answer(200, go);
		await coreAuth.check();
		expect(get(coreAuth).methods).toEqual(['router', 'entware']);
	});

	it('session found dead by status is an expired one', async () => {
		await signedIn();
		answer(200, OUT);
		await coreAuth.check();
		expect(get(coreAuth)).toMatchObject({ authenticated: false, login: null, lost: 'session_expired' });
	});

	it('no answer to status is not a logout', async () => {
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await failure(coreAuth.check());
		expect(get(coreAuth)).toMatchObject({ checked: true, authenticated: false });

		await signedIn();
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await failure(coreAuth.check());
		expect(get(coreAuth)).toMatchObject({ authenticated: true, login: 'admin' });
	});

	// Мутация: выход запросы не отменяет → красный.
	it('logout aborts requests in flight', async () => {
		await signedIn();
		answer(200, []);
		await coreFetch('/api/tunnels');
		const { signal } = fetchMock.mock.calls.at(-1)![1] as { signal: AbortSignal };
		expect(signal.aborted).toBe(false);
		answer(204);
		await coreAuth.logout();
		expect(signal.aborted).toBe(true);
	});

	it('logout: signed out only when the core has agreed', async () => {
		await signedIn();
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await failure(coreAuth.logout());
		expect(get(coreAuth).authenticated).toBe(true);

		answer(204);
		await coreAuth.logout();
		expect(get(coreAuth)).toMatchObject({ authenticated: false, login: null, method: null, lost: null });
		expect(fetchMock.mock.calls.at(-1)).toMatchObject(['/api/auth/logout', { method: 'POST' }]);
	});
});
