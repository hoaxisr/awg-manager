// Члены ctx, которые дают странице компонента панель и ядро (MODULES.md §6), — на настоящих сторах.
import '$lib/test-utils/dom';
import { get } from 'svelte/store';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({ goto: vi.fn(async () => {}), fetch: vi.fn<(url: string, init?: RequestInit) => Promise<Response>>() }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.stubGlobal('fetch', h.fetch);

const enter = vi.fn<(target: HTMLElement, ctx: ThirdPartyCtx) => unknown>();
vi.mock('/_x/foo/index.js', () => ({ mount: enter }));

import { notificationCenter } from '$lib/stores/notificationCenter';
import { notifications } from '$lib/stores/notifications';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { mountThirdParty, type Mounted, type ThirdPartyCtx } from './thirdParty';

let page: Mounted;
let ctx: ThirdPartyCtx;

beforeEach(async () => {
	vi.spyOn(console, 'error').mockImplementation(() => {});
	h.goto.mockClear();
	h.fetch.mockReset().mockImplementation(async () => new Response('{"a":1}'));
	page = mountThirdParty(document.createElement('div'), {
		name: 'foo',
		base: '/foo',
		entry: '/_x/foo/index.js',
		locale: 'ru',
		title: () => 'Foo',
		url: new URL('/foo', location.origin),
		onfail: vi.fn(),
		onheader: vi.fn(),
		onunsaved: vi.fn(),
		onask: vi.fn(),
	});
	await vi.waitFor(() => expect(enter).toHaveBeenCalled());
	ctx = enter.mock.lastCall![1];
});
afterEach(() => {
	page.unmount();
	enter.mockClear();
	vi.restoreAllMocks();
});

it('core: ручки ядра полным путём, прочее — отказ', async () => {
	expect(await ctx.core.put('/api/settings', { b: 2 })).toEqual({ a: 1 });
	expect(h.fetch).toHaveBeenCalledExactlyOnceWith('/api/settings', expect.objectContaining({ method: 'PUT', body: '{"b":2}' }));
	for (const path of ['settings', '//evil/api/', 'http://evil/api/']) expect(() => ctx.core.get(path), path).toThrow(TypeError);
});

it('go: любой адрес панели; чужой — отказ; после снятия — молчание', async () => {
	await ctx.go('/tunnels?x=1', { replaceState: true });
	expect(h.goto).toHaveBeenCalledExactlyOnceWith(new URL('/tunnels?x=1', location.origin), expect.objectContaining({ replaceState: true }));
	expect(() => ctx.go('//evil/')).toThrow(TypeError);
	page.unmount();
	await ctx.go('/tunnels');
	expect(h.goto).toHaveBeenCalledTimes(1);
});

it('onInvalidated: ключ ядра и причины; после снятия — тишина', async () => {
	const fn = vi.fn();
	ctx.onInvalidated('tunnels', fn);
	invalidateResource('tunnels', 'pingcheck');
	await new Promise((done) => setTimeout(done, LISTENER_COALESCE_MS + 20));
	expect(fn).toHaveBeenCalledExactlyOnceWith(new Set(['pingcheck']));
	page.unmount();
	invalidateResource('tunnels');
	await new Promise((done) => setTimeout(done, LISTENER_COALESCE_MS + 20));
	expect(fn).toHaveBeenCalledTimes(1);
});

it('onStream: из потоков ядра — только названные в договоре', () => {
	expect(() => ctx.onStream('pingcheck', () => {})).not.toThrow();
	expect(() => ctx.onStream('modules:progress', () => {})).toThrow(TypeError);
});

it('notify: подробности и действие; отказ действия — в консоль', async () => {
	ctx.notify('error', 'Не вышло', { duration: 0, details: 'EPIPE', action: { label: 'Ещё раз', onClick: () => Promise.reject(new Error('ой')) } });
	const [shown] = get(notifications);
	expect(shown).toMatchObject({ message: 'Не вышло', details: 'EPIPE', duration: 0 });
	expect(get(notificationCenter)[0]).toMatchObject({ message: 'Не вышло', details: 'EPIPE' });
	(shown.action as { onclick: () => void }).onclick();
	await vi.waitFor(() => expect(console.error).toHaveBeenCalledWith('foo: action failed', expect.objectContaining({ message: 'ой' })));
});
