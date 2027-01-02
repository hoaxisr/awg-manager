// Подстановки бандла (vite.component.ts) на заглушке `ctx`: до панели доходит то, что просила страница.
import { get, writable } from 'svelte/store';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ApiError as PanelError } from '$lib/api/core';
import type { PollingStore } from '$lib/stores/polling';
import { fakeCtx, type FakeCtx } from './fakeCtx.test-helper';
import * as core from './core';
import { coreAuth } from './coreAuth';
import { adopt, follow } from './ctx';
import * as events from './events';
import { goto } from './navigation';
import * as center from './notificationCenter';
import { notifications } from './notifications';
import * as clock from './serverClock';
import * as registry from './storeRegistry';

// Замена обязана отдавать то же, что настоящий модуль: страницы проверяются по нему.
type Same<Real, Swap extends Partial<Real>> = Swap;
export type Checked = [
	Same<typeof import('$lib/api/core'), Pick<typeof core, 'coreFetch' | 'apiFor'>>,
	Same<typeof import('$lib/api/events'), typeof events>,
	Same<typeof import('$lib/stores/storeRegistry'), typeof registry>,
	Same<typeof import('$lib/utils/serverClock'), typeof clock>,
	Same<typeof import('$lib/stores/coreAuth').coreAuth, typeof coreAuth>,
];

let ctx: FakeCtx;
beforeEach(() => adopt((ctx = fakeCtx())));
afterEach(() => localStorage.clear());

it('follow: у каждой открытой страницы подписка своя, отписка снимает её насовсем', () => {
	const offs = [vi.fn(), vi.fn()];
	const open = vi.fn().mockReturnValueOnce(offs[0]).mockReturnValueOnce(offs[1]);
	const stop = follow(open);
	const next = fakeCtx();
	adopt(next);
	expect(open.mock.calls).toEqual([[ctx], [next]]);
	stop();
	expect(offs.map((off) => off.mock.calls.length)).toEqual([0, 1]);
	adopt(fakeCtx());
	expect(open).toHaveBeenCalledTimes(2);
});

it('api: метод, путь модуля, тело и настройки; текст — отдельно', async () => {
	const api = core.apiFor('foo');
	await api.get('/a');
	await api.text('/log');
	await api.post('/b', { x: 1 }, { keepalive: true });
	await api.del('/c');
	expect(ctx.core.get).toHaveBeenCalledExactlyOnceWith('/api/m/foo/a');
	expect(ctx.core.text).toHaveBeenCalledExactlyOnceWith('/api/m/foo/log');
	expect(ctx.core.post).toHaveBeenCalledExactlyOnceWith('/api/m/foo/b', { x: 1 }, { keepalive: true });
	expect(ctx.core.del.mock.lastCall?.[0]).toBe('/api/m/foo/c');
});

it('api: отмену и предел размера панель не даёт — отказ, а не молчание', async () => {
	await expect(core.coreFetch('/api/x', { signal: new AbortController().signal })).rejects.toThrow('signal');
	await expect(core.coreFetch('/api/x', { maxBytes: 1 })).rejects.toThrow('maxBytes');
});

it('отказ панели узнаётся классом бандла', () => {
	expect(new PanelError('not_found', 'm', 404)).toBeInstanceOf(core.ApiError);
	expect(new TypeError('x')).not.toBeInstanceOf(core.ApiError);
});

it('вход: 401 — нет, другой отказ — наружу', async () => {
	expect(await coreAuth.check()).toBe(true);
	ctx.core.get.mockRejectedValueOnce(new PanelError('auth_required', 'm', 401));
	expect(await coreAuth.check()).toBe(false);
	ctx.core.get.mockRejectedValueOnce(new PanelError('internal', 'm', 500));
	await expect(coreAuth.check()).rejects.toMatchObject({ status: 500 });
});

it('стор: перечитан при каждом открытии и по подсказке, кроме той, что он пропускает', () => {
	const store = { ...writable(), invalidate: vi.fn() } as unknown as PollingStore<unknown> & { invalidate: ReturnType<typeof vi.fn> };
	registry.registerStore('tunnels', store, 'pingcheck');
	expect(store.invalidate).toHaveBeenCalledTimes(1);
	const [key, hint] = ctx.onInvalidated.mock.lastCall!;
	hint(new Set(['pingcheck']));
	expect([key, store.invalidate.mock.calls.length]).toEqual(['tunnels', 1]);
	hint(new Set(['pingcheck', 'state']));
	hint(null);
	expect(store.invalidate).toHaveBeenCalledTimes(3);
	adopt(fakeCtx());
	expect(store.invalidate).toHaveBeenCalledTimes(4);
});

it('уведомление: действие и ссылка в форме договора', () => {
	const onclick = vi.fn();
	notifications.warning('т', { details: 'д', action: { label: 'л', onclick } });
	notifications.success('т', { action: { label: 'л', href: '/a' } });
	notifications.info('т');
	expect(ctx.notify.mock.calls).toEqual([
		['warning', 'т', { details: 'д', action: { label: 'л', onClick: onclick } }],
		['success', 'т', { action: { label: 'л', href: '/a' } }],
		['info', 'т', { action: undefined }],
	]);
});

it('центр уведомлений: записанное панелью видно сразу', async () => {
	const panel = (await import('$lib/stores/notificationCenter')).createNotificationCenterStore();
	expect(get(center.notificationCenter)).toEqual([]);
	panel.record({ type: 'error', message: 'м', ts: Date.now() });
	expect(get(center.notificationCenter)).toMatchObject([{ message: 'м' }]);
});

it('часы, поток и переход — у панели', async () => {
	ctx.now.mockReturnValue(Date.now() + 60_000);
	expect(clock.serverNow(1000)).toBeGreaterThan(60_900);
	const fn = vi.fn();
	events.onStream('foo.log', fn);
	expect(ctx.onStream).toHaveBeenCalledExactlyOnceWith('foo.log', fn);
	await goto('?tab=a', { noScroll: true });
	expect(ctx.go).toHaveBeenCalledExactlyOnceWith('?tab=a', { noScroll: true });
});
