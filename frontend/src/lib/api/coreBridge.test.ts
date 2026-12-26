import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MODULE_RESOURCE_KEYS } from '$lib/modules/resources';
import { coreAuth } from '$lib/stores/coreAuth';
import { LISTENER_COALESCE_MS, onResourceInvalidated, type ResourceKey } from '$lib/stores/storeRegistry';
import { corePath, onCoreStream, startCoreEvents } from './coreBridge';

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
	connected() {
		this.emit('connected', { instanceId: 'i-1' });
	}
}

let sources: FakeSource[];
let stops: (() => void)[];
const fetchMock = vi.fn<typeof fetch>();

function start() {
	const stop = startCoreEvents({
		source: (url) => {
			const es = new FakeSource(url);
			sources.push(es);
			return es as unknown as EventSource;
		},
	});
	stops.push(stop);
	return stop;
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
/** То же, что открытие страницы модуля: CoreLogin спрашивает ядро. */
async function openPage(authenticated = true) {
	answer({ authenticated, ...(authenticated ? { who: { login: 'admin', method: 'router' } } : {}), methods: ['router'] });
	await coreAuth.check();
}
async function signIn() {
	answer({ login: 'admin', method: 'router' });
	await coreAuth.login('admin', 'pw', 'router');
}

beforeEach(() => {
	sources = [];
	stops = [];
	vi.useFakeTimers();
	vi.stubGlobal('fetch', fetchMock);
	vi.stubEnv('VITE_CORE_TARGET', 'http://127.0.0.1:8090');
});
afterEach(async () => {
	for (const stop of stops) stop();
	fetchMock.mockReset();
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
	await coreAuth.logout();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
});

describe('corePath', () => {
	it('corePath is identity without the flag', () => {
		expect(corePath('/api/tunnels')).toBe('/_core/api/tunnels');
		vi.stubEnv('VITE_CORE_TARGET', '');
		expect(corePath('/api/tunnels')).toBe('/api/tunnels');
	});

	it('production build ignores the flag', () => {
		vi.stubEnv('DEV', false);
		expect(corePath('/api/tunnels')).toBe('/api/tunnels');
	});
});

describe('startCoreEvents', () => {
	it('bridge forwards resource:invalidated', async () => {
		start();
		await openPage();
		const note = listen('hello.note');
		sources[0].emit('resource:invalidated', { resource: 'hello.note', reason: 'saved' });
		settle();
		expect(note.mock.calls).toEqual([['saved']]);
	});

	it('bridge re-invalidates on reconnect only', async () => {
		start();
		await openPage();
		const fns = (['tunnels', 'modules', 'ports', 'publications', ...MODULE_RESOURCE_KEYS] as const).map(listen);
		sources[0].connected();
		settle();
		for (const fn of fns) expect(fn).not.toHaveBeenCalled();
		sources[0].connected();
		settle();
		for (const fn of fns) expect(fn).toHaveBeenCalledOnce();
	});

	it('bridge re-invalidates settings on reconnect', async () => {
		start();
		await openPage();
		const settings = listen('settings');
		sources[0].connected();
		settle();
		expect(settings).not.toHaveBeenCalled();
		sources[0].connected();
		settle();
		expect(settings).toHaveBeenCalledOnce();
	});

	it('bridge delivers a named stream', async () => {
		const progress = { name: 'tg', step: 'download', done: 4, total: 9 };
		start();
		await openPage();
		// Подписка на уже открытом потоке; вторая по тому же имени — не второй экземпляр события.
		const first = vi.fn();
		const second = vi.fn();
		const off = onCoreStream('modules:progress', first);
		stops.push(off, onCoreStream('modules:progress', second));
		sources[0].emit('modules:progress', progress);
		sources[0].emit('freevpn.scan', { n: 1 });
		expect(first.mock.calls).toEqual([[progress]]);
		off();
		sources[0].emit('modules:progress', progress);
		expect(first).toHaveBeenCalledOnce();
		expect(second).toHaveBeenCalledTimes(2);
	});

	it('a named stream survives a new sign-in', async () => {
		start();
		const fn = vi.fn();
		stops.push(onCoreStream('modules:progress', fn));
		await openPage();
		sources[0].emit('modules:progress', { done: 1 });
		await openPage(false);
		await signIn();
		sources[1].emit('modules:progress', { done: 2 });
		expect(fn.mock.calls).toEqual([[{ done: 1 }], [{ done: 2 }]]);
	});

	it('bridge is not started without the flag', async () => {
		vi.stubEnv('VITE_CORE_TARGET', '');
		start();
		await openPage();
		expect(sources).toHaveLength(0);
	});

	it('opens the stream only after sign-in', async () => {
		start();
		await openPage(false);
		expect(sources).toHaveLength(0);
		await signIn();
		expect(sources.map((s) => s.url)).toEqual(['/_core/api/events']);
	});

	it('session loss closes the stream, new sign-in opens another and catches up', async () => {
		start();
		await openPage();
		sources[0].connected();
		await openPage(false);
		expect(sources[0].readyState).toBe(2);
		await signIn();
		expect(sources).toHaveLength(2);
		const tunnels = listen('tunnels');
		sources[1].connected();
		settle();
		expect(tunnels).toHaveBeenCalledOnce();
	});

	it('opening a page keeps a live stream and replaces a refused one', async () => {
		start();
		await openPage();
		await openPage();
		expect(sources).toHaveLength(1);
		sources[0].readyState = 0; // EventSource переподключается сам
		await openPage();
		expect(sources).toHaveLength(1);
		sources[0].readyState = 2;
		await openPage();
		expect(sources).toHaveLength(2);
	});

	it('stop closes the stream for good', async () => {
		const stop = start();
		await openPage();
		stop();
		expect(sources[0].readyState).toBe(2);
		await openPage();
		expect(sources).toHaveLength(1);
	});
});
