// Доступность «Подписок» для меню и страницы: пока движок или статус sing-box
// неизвестны — loading; список подписок нужен (и запрашивается) только когда
// sing-box не установлен.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const status = (data: unknown, lastFetchedAt = 1) => ({ data, status: data === null ? 'loading' : 'fresh', error: null, lastFetchedAt, consecutiveFailures: 0 });
	const subs = writable(status([] as unknown[]));
	const listeners = { active: 0 };
	return {
		status,
		listeners,
		fircStatus: writable<unknown>(null),
		fircStatusError: writable<string | null>(null),
		settings: writable<unknown>(null),
		singboxStatus: writable(status(null, 0)),
		subs,
		subsSubscribe: vi.fn((run: (v: unknown) => void) => {
			listeners.active++;
			const stop = subs.subscribe(run);
			return () => {
				listeners.active--;
				stop();
			};
		}),
	};
});

vi.mock('$lib/stores/firc', async (orig) => ({
	...(await orig<typeof import('$lib/stores/firc')>()),
	fircStatus: h.fircStatus,
	fircStatusError: h.fircStatusError,
}));
vi.mock('$lib/stores/singboxRouter', () => ({ singboxRouter: { settings: h.settings } }));
vi.mock('$lib/stores/singbox', () => ({ singboxStatus: h.singboxStatus }));
vi.mock('$lib/stores/subscriptions', () => ({ subscriptionsStore: { subscribe: h.subsSubscribe } }));

import { subscriptionsAvailable } from './subscriptionsAvailability';

beforeEach(() => {
	vi.clearAllMocks();
	h.fircStatus.set(null);
	h.fircStatusError.set(null);
	h.settings.set(null);
	h.singboxStatus.set(h.status(null, 0));
	h.subs.set(h.status([]));
});

const fircReady = (selected: boolean) => h.fircStatus.set({ state: 'ready', selected, running: true });

describe('subscriptionsAvailable', () => {
	it('ни статуса firc, ни настроек sing-box — loading', () => {
		h.singboxStatus.set(h.status({ installed: true, running: true }));
		expect(get(subscriptionsAvailable)).toBe('loading');
	});

	it('статус firc не загрузился — решают настройки, без вечной загрузки', () => {
		h.singboxStatus.set(h.status({ installed: true, running: true }));
		h.fircStatusError.set('boom');
		expect(get(subscriptionsAvailable)).toBe('available');
	});

	it('firc владеет маршрутизацией — firc', () => {
		fircReady(true);
		expect(get(subscriptionsAvailable)).toBe('firc');
	});

	it('sing-box установлен — available, стор подписок не запрашивается', () => {
		fircReady(false);
		h.singboxStatus.set(h.status({ installed: true, running: true }));
		const values: string[] = [];
		const stop = subscriptionsAvailable.subscribe((v) => values.push(v));
		stop();
		expect(values.at(-1)).toBe('available');
		expect(h.subsSubscribe).not.toHaveBeenCalled();
	});

	it('не установлен — смотрит на сохранённые подписки; установили — отписывается', () => {
		fircReady(false);
		h.singboxStatus.set(h.status({ installed: false, running: false }));
		const values: string[] = [];
		const stop = subscriptionsAvailable.subscribe((v) => values.push(v));
		expect(values.at(-1)).toBe('not-installed');
		h.subs.set(h.status([{ id: 's1' }]));
		expect(values.at(-1)).toBe('available');
		expect(h.listeners.active).toBe(1);
		h.singboxStatus.set(h.status({ installed: true, running: false }));
		expect(h.listeners.active).toBe(0);
		expect(values.at(-1)).toBe('available');
		stop();
		expect(h.subsSubscribe).toHaveBeenCalledTimes(1);
	});
});
