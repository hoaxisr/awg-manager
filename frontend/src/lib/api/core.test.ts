import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError, apiFor, coreFetch, onAuthLoss, type AuthLoss } from './core';
import { noteServerDate, serverNow } from '$lib/utils/serverClock';

const fetchMock = vi.fn();
const sockets: string[] = [];

class FakeSocket {
	constructor(public url: string) {
		sockets.push(url);
	}
}

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
	vi.stubGlobal('WebSocket', FakeSocket);
	vi.stubGlobal('location', { protocol: 'http:', host: '192.168.1.1:2222' });
});

afterEach(() => {
	fetchMock.mockReset();
	sockets.length = 0;
	vi.unstubAllGlobals();
});

function answer(status: number, body: string | null) {
	fetchMock.mockResolvedValueOnce(new Response(body, { status }));
}

const failure = (p: Promise<unknown>) =>
	p.then(
		() => expect.unreachable('ожидался отказ'),
		(e: unknown) => e,
	);

describe('coreFetch', () => {
	it('takes the router clock from the Date header', async () => {
		const hour = 3_600_000;
		fetchMock.mockResolvedValueOnce(new Response('{}', { headers: { date: new Date(Date.now() + hour).toUTCString() } }));
		await coreFetch('/api/settings');
		expect(Math.abs(serverNow() - Date.now() - hour)).toBeLessThan(5_000);
		noteServerDate(new Date().toUTCString());
	});

	it('returns the bare body', async () => {
		answer(200, '{"note":"hi"}');
		expect(await coreFetch('/api/settings')).toEqual({ note: 'hi' });
		const [url, init] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/settings');
		expect(init).toMatchObject({ method: 'GET', credentials: 'same-origin' });
		expect(init.body).toBeUndefined();
	});

	// Строки — из теста `error_body_omits_empty_details` (rust/crates/awgm-proto/src/error.rs).
	it('reads the flat error body of the core', async () => {
		answer(404, '{"code":"not_found","message":"нет"}');
		const bare = await failure(coreFetch('/api/x'));
		expect(bare).toBeInstanceOf(ApiError);
		expect(bare).toMatchObject({ code: 'not_found', message: 'нет', status: 404, details: undefined });

		answer(404, '{"code":"not_found","message":"нет","details":{"capability":"ndms.write"}}');
		expect(await failure(coreFetch('/api/x'))).toMatchObject({
			code: 'not_found',
			message: 'нет',
			status: 404,
			details: { capability: 'ndms.write' },
		});
	});

	it('calls onAuthLoss for auth_required and session_expired, not for auth_failed', async () => {
		const seen: AuthLoss[] = [];
		const off = onAuthLoss((why) => seen.push(why));
		try {
			for (const code of ['auth_required', 'auth_failed', 'session_expired']) {
				answer(401, JSON.stringify({ code, message: 'm' }));
				expect(await failure(coreFetch('/api/x'))).toMatchObject({ code, status: 401 });
			}
			expect(seen).toEqual(['auth_required', 'session_expired']);
		} finally {
			off();
		}
		answer(401, '{"code":"auth_required","message":"m"}');
		await failure(coreFetch('/api/x'));
		expect(seen).toHaveLength(2);
	});

	// Мутации: 401 не отменяет; отменяет и вопросы о входе; отмена на все будущие запросы → красный.
	it('core_401_aborts_inflight', async () => {
		// Как настоящий fetch: до ответа отвергается по сигналу.
		const hang = () =>
			fetchMock.mockImplementationOnce(
				(_url: string, { signal }: RequestInit) =>
					new Promise((_done, fail) => signal?.addEventListener('abort', () => fail(signal.reason as Error))),
			);
		const seen = (p: Promise<unknown>) => {
			const end = vi.fn();
			p.then(() => end('ответ'), (e: Error) => end(e.name));
			return end;
		};
		for (let i = 0; i < 3; i++) hang();
		const plain = seen(coreFetch('/api/tunnels'));
		const own = seen(coreFetch('/api/modules', { signal: new AbortController().signal }));
		const status = seen(coreFetch('/api/auth/status'));

		answer(401, '{"code":"auth_failed","message":"m"}');
		await failure(coreFetch('/api/x'));
		expect(plain).not.toHaveBeenCalled();

		answer(401, '{"code":"session_expired","message":"m"}');
		expect(await failure(coreFetch('/api/x'))).toMatchObject({ code: 'session_expired' });
		await new Promise((done) => setTimeout(done));
		expect(plain.mock.calls).toEqual([['AbortError']]);
		expect(own.mock.calls).toEqual([['AbortError']]);
		expect(status).not.toHaveBeenCalled();

		hang();
		const next = seen(coreFetch('/api/tunnels'));
		await new Promise((done) => setTimeout(done));
		expect(next).not.toHaveBeenCalled();
	});

	it('returns undefined on 204', async () => {
		answer(204, null);
		expect(await coreFetch('/api/x', { method: 'DELETE' })).toBeUndefined();
	});

	it('returns undefined on 202 without a body', async () => {
		answer(202, '');
		expect(await coreFetch('/api/modules/update', { method: 'POST' })).toBeUndefined();
	});

	it('sends binary body as raw application/octet-stream without json wrapping', async () => {
		const file = new File([new Uint8Array([0x28, 0xb5, 0x2f, 0xfd])], 'secret-name.tar.zst', { type: 'application/zstd' });
		const ac = new AbortController();
		answer(202, '');
		expect(await coreFetch('/api/modules/probe-file', { method: 'POST', body: file, signal: ac.signal })).toBeUndefined();
		const [url, init] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/modules/probe-file');
		expect(init.method).toBe('POST');
		expect(init.headers).toEqual({ 'Content-Type': 'application/octet-stream' });
		expect(init.body).toBe(file);
		expect(init.signal).toBeInstanceOf(AbortSignal);
	});

	it('maps 413 body_too_large error on binary upload', async () => {
		answer(413, '{"code":"body_too_large","message":"слишком большой архив"}');
		const err = await failure(coreFetch('/api/modules/probe-file', { method: 'POST', body: new Blob([new Uint8Array([1, 2, 3])]) }));
		expect(err).toBeInstanceOf(ApiError);
		expect(err).toMatchObject({ code: 'body_too_large', message: 'слишком большой архив', status: 413 });
	});

	it('unparsable error body becomes bad_response', async () => {
		for (const body of ['<html>', '', 'null', '{"code":"x"}', '{"error":{"code":"x","message":"m"}}']) {
			answer(502, body);
			const err = await failure(coreFetch('/api/x'));
			expect(err, body).toBeInstanceOf(ApiError);
			expect(err, body).toMatchObject({ code: 'bad_response', status: 502 });
		}
	});

	it('unparsable success body becomes bad_response', async () => {
		answer(200, '<html>');
		const err = await failure(coreFetch('/api/x'));
		expect(err).toBeInstanceOf(ApiError);
		expect(err).toMatchObject({ code: 'bad_response', status: 200 });
	});
});

describe('apiFor', () => {
	const api = apiFor('terminal');

	it('prefixes module path', async () => {
		for (let i = 0; i < 5; i++) answer(204, null);
		await api.get('/note');
		await api.post('/note', { a: 1 });
		await api.put('/note', { a: 2 });
		await api.patch('/note', { a: 3 });
		await api.del('/note');
		expect(fetchMock.mock.calls.map(([url, init]) => [init.method, url, init.body])).toEqual([
			['GET', '/api/m/terminal/note', undefined],
			['POST', '/api/m/terminal/note', '{"a":1}'],
			['PUT', '/api/m/terminal/note', '{"a":2}'],
			['PATCH', '/api/m/terminal/note', '{"a":3}'],
			['DELETE', '/api/m/terminal/note', undefined],
		]);
		expect(fetchMock.mock.calls[1][1].headers).toEqual({ 'Content-Type': 'application/json' });
	});

	it('post passes keepalive', async () => {
		answer(204, null);
		await api.post('/close', { sid: 'a' }, { keepalive: true });
		expect(fetchMock.mock.calls[0][1].keepalive).toBe(true);
	});

	it('ws asks a ticket and opens the socket with it', async () => {
		answer(200, '{"ticket":"0a1b"}');
		const ws = await api.ws('/ws');
		expect(ws).toBeInstanceOf(FakeSocket);
		expect(fetchMock).toHaveBeenCalledTimes(1);
		expect(fetchMock.mock.calls[0]).toMatchObject(['/api/auth/ticket', { method: 'POST' }]);
		expect(sockets).toEqual(['ws://192.168.1.1:2222/api/m/terminal/ws?ticket=0a1b']);
	});

	it('ws uses wss on https and keeps the query of the module', async () => {
		vi.stubGlobal('location', { protocol: 'https:', host: 'r.example' });
		answer(200, '{"ticket":"0a1b"}');
		await api.ws('/ws?client=c&cols=80');
		expect(sockets).toEqual(['wss://r.example/api/m/terminal/ws?client=c&cols=80&ticket=0a1b']);
	});

	it('ws without a ticket rejects, reports the auth loss and opens no socket', async () => {
		const lost = vi.fn();
		const off = onAuthLoss(lost);
		try {
			answer(401, '{"code":"session_expired","message":"сессия закончилась, войдите снова"}');
			expect(await failure(api.ws('/ws'))).toMatchObject({ code: 'session_expired', status: 401 });
		} finally {
			off();
		}
		expect(lost.mock.calls).toEqual([['session_expired']]);
		expect(sockets).toEqual([]);
	});

	// Мутации: убрать `close()` на ошибке; открыть заново; не разбирать имя события.
	it('sse delivers named events, closes on error and does not reopen', () => {
		const sources: FakeSource[] = [];
		class FakeSource {
			closed = 0;
			onerror: (() => void) | null = null;
			handlers = new Map<string, (e: { data: string }) => void>();
			constructor(public url: string) {
				sources.push(this);
			}
			addEventListener(name: string, fn: (e: { data: string }) => void) {
				this.handlers.set(name, fn);
			}
			close() {
				this.closed++;
			}
		}
		vi.stubGlobal('EventSource', FakeSource);
		const got: unknown[] = [];
		const ended = vi.fn();
		const off = apiFor('firc').sse('/v1/groups/a/sync/events', ['progress', 'done'], (name, data) => got.push([name, data]), ended);
		const [source] = sources;
		expect(source.url).toBe('/api/m/firc/v1/groups/a/sync/events');
		source.handlers.get('progress')!({ data: '{"listId":"1"}' });
		source.handlers.get('done')!({ data: 'not json' });
		expect(got).toEqual([['progress', { listId: '1' }]]);
		source.onerror!();
		expect(source.closed).toBe(1);
		expect(ended).toHaveBeenCalledOnce();
		expect(sources).toHaveLength(1);
		off();
		expect(source.closed).toBe(2);
	});
});
