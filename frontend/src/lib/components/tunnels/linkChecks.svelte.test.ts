import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushSync } from 'svelte';
import type { TunnelListItem } from '$lib/types';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return { connectivity: writable(new Map()), unsettled: writable(new Set<string>()), check: vi.fn() };
});
vi.mock('$lib/stores/tunnels', () => ({ tunnels: { connectivityMap: h.connectivity, unsettled: h.unsettled } }));
vi.mock('$lib/utils/tunnelActions', () => ({ checkTunnelLink: h.check }));

import { watchLinkChecks } from './linkChecks.svelte';

const t = (id: string, over: Partial<TunnelListItem> = {}) => ({ id, status: 'running', ...over }) as TunnelListItem;
const checked = () => h.check.mock.calls.map(([id]) => id);

let list = $state<TunnelListItem[]>([]);
let links!: { readonly waiting: number };
let stop = () => {};

function watch(items: TunnelListItem[]) {
	list = items;
	stop = $effect.root(() => {
		links = watchLinkChecks(() => list);
	});
	flushSync();
}
const set = (items: TunnelListItem[]) => {
	list = items;
	flushSync();
};

beforeEach(() => {
	vi.useFakeTimers();
	h.check.mockReset();
	h.connectivity.set(new Map());
	h.unsettled.set(new Set());
});
afterEach(() => {
	stop();
	vi.useRealTimers();
});

describe('watchLinkChecks', () => {
	it('спрашивает по одному с разбежкой; выключенных и без проверки — нет', () => {
		watch([t('a'), t('off', { status: 'stopped' }), t('nocheck', { connectivityCheck: { method: 'disabled' } }), t('b', { status: 'broken' })]);
		expect(links.waiting).toBe(2);
		vi.advanceTimersByTime(0);
		expect(checked()).toEqual(['a']);
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['a', 'b']);
		expect(links.waiting).toBe(0);
	});

	it('итог уже есть — не спрашивает; новый снимок списка вопрос не повторяет', () => {
		h.connectivity.set(new Map([['a', { connected: true, latency: 1 }]]));
		watch([t('a'), t('b')]);
		vi.advanceTimersByTime(1000);
		set([t('a'), t('b')]);
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['b']);
	});

	it('пока операция не отразилась в снимке — ждёт, потом спрашивает заново', () => {
		watch([t('a')]);
		vi.advanceTimersByTime(1000);
		h.unsettled.set(new Set(['a']));
		flushSync();
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['a']);
		h.unsettled.set(new Set());
		flushSync();
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['a', 'a']);
	});

	it('туннель выключили до своей очереди — проверка не уходит', () => {
		watch([t('a'), t('b')]);
		vi.advanceTimersByTime(0);
		set([t('a'), t('b', { status: 'stopped' })]);
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['a']);
		expect(links.waiting).toBe(0);
	});

	it('итог устарел и пропал — спрашивает снова', () => {
		h.connectivity.set(new Map([['a', { connected: true, latency: 1 }]]));
		watch([t('a')]);
		h.connectivity.set(new Map());
		flushSync();
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['a']);
	});

	it('страницу закрыли — оставшиеся проверки сняты', () => {
		watch([t('a'), t('b')]);
		vi.advanceTimersByTime(0);
		stop();
		vi.advanceTimersByTime(1000);
		expect(checked()).toEqual(['a']);
	});
});
