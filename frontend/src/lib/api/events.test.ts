import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

vi.mock('$app/environment', () => ({ version: '3.0.0', browser: true, dev: false, building: false }));

import { coreAuth } from '$lib/stores/coreAuth';
import { link, mismatch, restarting } from '$lib/stores/link';
import { LISTENER_COALESCE_MS, onResourceInvalidated, type ResourceKey } from '$lib/stores/storeRegistry';
import { coreFetch } from './core';
import { onStream, startEvents } from './events';

/** Кадры ядра: `events` в rust/crates/awgm-core/src/http/events.rs. */
class FakeSource extends EventTarget {
	readonly CLOSED = 2;
	readyState = 1;
	constructor(readonly url: string) {
		super();
	}
	close() {
		this.readyState = this.CLOSED;
	}
	emit(name: string, data: unknown) {
		this.dispatchEvent(new MessageEvent(name, { data: JSON.stringify(data) }));
	}
	connected(version = '3.0.0', instanceId = 'i-1') {
		this.dispatchEvent(new Event('open'));
		this.emit('connected', { instanceId, version });
	}
	/** Обрыв: браузер переподключается сам. */
	broken() {
		this.readyState = 0;
		this.dispatchEvent(new Event('error'));
	}
	/** Ответ не 200: браузер больше не вернётся. */
	refused() {
		this.readyState = this.CLOSED;
		this.dispatchEvent(new Event('error'));
	}
}

let sources: FakeSource[];
let stops: (() => void)[];
let hidden: boolean;
const fetchMock = vi.fn<typeof fetch>();
const reload = vi.fn();
const last = () => sources.at(-1)!;
const live = () => sources.filter((s) => s.readyState !== 2).length;

function start() {
	const stop = startEvents({
		source: (url) => {
			const es = new FakeSource(url);
			sources.push(es);
			return es as unknown as EventSource;
		},
	});
	stops.push(stop);
	return stop;
}

function show(visible: boolean) {
	hidden = !visible;
	document.dispatchEvent(new Event('visibilitychange'));
}

/** Подписчик ключа; подсказки реестр склеивает в пачку. */
function listen(key: ResourceKey) {
	const fn = vi.fn();
	stops.push(onResourceInvalidated(key, fn));
	return fn;
}
const settle = () => vi.advanceTimersByTime(LISTENER_COALESCE_MS);

function answer(body: unknown, status = 200) {
	fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(body), { status }));
}
const IN = { authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router'] };
const OUT = { authenticated: false, methods: ['router'] };
async function signIn() {
	answer({ login: 'admin', method: 'router' });
	await coreAuth.login('admin', 'pw', 'router');
}
async function signOut() {
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
	await coreAuth.logout();
}

beforeEach(async () => {
	sources = [];
	stops = [];
	hidden = false;
	vi.useFakeTimers();
	vi.stubGlobal('fetch', fetchMock);
	vi.stubGlobal('location', { reload });
	Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
	await signIn();
	fetchMock.mockReset();
});
afterEach(async () => {
	for (const stop of stops) stop();
	fetchMock.mockReset();
	await signOut();
	reload.mockReset();
	sessionStorage.clear();
	mismatch.set(null);
	link.set('up');
	Reflect.deleteProperty(document, 'hidden');
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('startEvents', () => {
	// Мутации: открывает и без входа; на каждое известие о входе — новый поток; выход поток не закрывает → красный.
	it('events_one_stream_per_tab', async () => {
		await signOut();
		const stop = start();
		expect(sources).toHaveLength(0);
		await signIn();
		expect(sources.map((s) => s.url)).toEqual(['/api/events']);
		answer(IN);
		await coreAuth.check();
		show(true);
		last().broken();
		expect(sources).toHaveLength(1);

		await signOut();
		expect(live()).toBe(0);
		await signIn();
		expect([sources.length, live()]).toEqual([2, 1]);

		stop();
		show(true);
		await signIn();
		expect([sources.length, live()]).toEqual([2, 0]);
	});

	// Мутации: `visibilitychange` не слушает; открывает в скрытой вкладке; ждёт в скрытой → красный.
	it('events_closed_while_hidden', async () => {
		hidden = true;
		start();
		expect(sources).toHaveLength(0);
		show(true);
		expect(sources).toHaveLength(1);
		show(false);
		expect(live()).toBe(0);

		// Отказ и сразу уход со вкладки: ни ответ о входе, ни пауза поток не открывают.
		show(true);
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		last().refused();
		show(false);
		await vi.advanceTimersByTimeAsync(10_000);
		expect(sources).toHaveLength(2);
		show(true);
		fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		last().refused();
		await vi.advanceTimersByTimeAsync(100);
		show(false);
		await vi.advanceTimersByTimeAsync(10_000);
		expect(sources).toHaveLength(3);
		show(true);
		expect([sources.length, live()]).toEqual([4, 1]);
	});

	// Мутации: только при повторном подключении; только по `open` → красный.
	it('events_connected_invalidates_all', () => {
		start();
		const [tunnels, modules] = [listen('tunnels'), listen('modules')];
		for (const times of [1, 2]) {
			last().dispatchEvent(new Event('open'));
			settle();
			expect(tunnels).toHaveBeenCalledTimes(times - 1);
			last().connected();
			settle();
			expect(tunnels).toHaveBeenCalledTimes(times);
			expect(modules).toHaveBeenCalledTimes(times);
		}
	});

	// Мутация: причина или ключ не переданы → красный.
	it('resource:invalidated reaches only its key', () => {
		start();
		const [tunnels, modules] = [listen('tunnels'), listen('modules')];
		last().emit('resource:invalidated', { resource: 'tunnels', reason: 'changed' });
		settle();
		expect(tunnels.mock.calls).toEqual([[new Set(['changed'])]]);
		expect(modules).not.toHaveBeenCalled();
	});

	// Мутация: перезагрузка по `instanceId` → красный.
	it('events_instance_change_does_not_reload', () => {
		start();
		last().connected('3.0.0', 'i-1');
		last().connected('3.0.0', 'i-2');
		expect(reload).not.toHaveBeenCalled();
		expect(get(mismatch)).toBeNull();
	});

	// Мутации: без отметки в `sessionStorage`; отметка без версии ядра; полоса не снимается → красный.
	it('events_version_mismatch_reloads_once', () => {
		start();
		last().connected('3.0.1');
		expect(reload).toHaveBeenCalledTimes(1);
		expect(get(mismatch)).toBeNull();

		// Страница после перезагрузки: оболочка та же.
		last().connected('3.0.1');
		last().connected('3.0.1');
		expect(reload).toHaveBeenCalledTimes(1);
		expect(get(mismatch)).toEqual({ shell: '3.0.0', core: '3.0.1' });

		last().connected('3.0.0');
		expect(get(mismatch)).toBeNull();
		last().connected('3.0.2');
		expect(reload).toHaveBeenCalledTimes(2);
	});

	// Мутации: без try/catch; при отказе хранилища всё равно перезагрузить → красный.
	it('events_version_mismatch_without_storage_shows_strip', () => {
		vi.stubGlobal('sessionStorage', {
			getItem: () => {
				throw new DOMException('denied', 'SecurityError');
			},
			clear: () => {},
		});
		start();
		last().connected('3.0.1');
		expect(reload).not.toHaveBeenCalled();
		expect(get(mismatch)).toEqual({ shell: '3.0.0', core: '3.0.1' });
	});

	// Мутации: пауза растёт; без запроса статуса; запрос и при обрыве → красный.
	it('events_closed_asks_auth_once', async () => {
		start();
		last().broken();
		await vi.advanceTimersByTimeAsync(10_000);
		expect(fetchMock).not.toHaveBeenCalled();
		expect(sources).toHaveLength(1);

		for (let n = 1; n <= 10; n++) {
			// Сессия есть — и ответа нет: дальше одно и то же.
			if (n % 2) answer(IN);
			else fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
			last().refused();
			await vi.advanceTimersByTimeAsync(1999);
			expect(sources).toHaveLength(n);
			await vi.advanceTimersByTimeAsync(1);
			expect(sources).toHaveLength(n + 1);
			expect(fetchMock).toHaveBeenCalledTimes(n);
		}
		expect(fetchMock.mock.calls.every(([url]) => url === '/api/auth/status')).toBe(true);

		answer(OUT);
		last().refused();
		await vi.advanceTimersByTimeAsync(10_000);
		expect(sources).toHaveLength(11);
		expect(get(coreAuth)).toMatchObject({ authenticated: false, lost: 'session_expired' });
	});

	// Мутация: 401 транспорта поток не закрывает → красный.
	it('a 401 of any request closes the stream', async () => {
		start();
		answer({ code: 'session_expired', message: 'm' }, 401);
		await coreFetch('/api/tunnels').catch(() => {});
		expect(live()).toBe(0);
	});

	// Мутации: `up` по `open` (пустой поток останавливающегося ядра); `down` только при отказе;
	// обрыв прошлого входа виден следующему; `restarting` снят обрывом, `open` или не снят `connected` → красный.
	it('link follows the stream', async () => {
		start();
		expect(get(link)).toBe('up');
		last().connected();
		restarting.set(true);
		last().broken();
		expect(get(link)).toBe('down');
		last().dispatchEvent(new Event('open'));
		expect(get(link)).toBe('down');
		expect(get(restarting)).toBe(true);
		last().connected();
		expect(get(link)).toBe('up');
		expect(get(restarting)).toBe(false);

		last().broken();
		await signOut();
		await signIn();
		expect(get(link)).toBe('up');
	});
});

describe('onStream', () => {
	// Мутации: на открытый поток не вешается; на новый поток не переносится; отписка снимает не то → красный.
	it('delivers through reconnects until unsubscribed', () => {
		const [early, late] = [vi.fn(), vi.fn()];
		const offEarly = onStream('modules:progress', early);
		start();
		stops.push(onStream('modules:progress', late));
		last().emit('modules:progress', { done: 1 });
		show(false);
		show(true);
		last().emit('modules:progress', { done: 2 });
		offEarly();
		last().emit('modules:progress', { done: 3 });
		last().emit('hello.tick', { done: 4 });
		show(false);
		show(true);
		last().emit('modules:progress', { done: 5 });
		expect(early.mock.calls).toEqual([[{ done: 1 }], [{ done: 2 }]]);
		expect(late.mock.calls).toEqual([1, 2, 3, 5].map((done) => [{ done }]));
	});
});
