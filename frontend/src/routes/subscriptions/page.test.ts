// «Подписки» — своя страница: пояснение, когда подписки недоступны, разделы
// подписок и групп, одна волна задержек при открытии (поиск её не повторяет).
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { Subscription } from '$lib/types';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const polling = <T>(data: T) => {
		const state = writable({ data, status: 'fresh', error: null as string | null, lastFetchedAt: 1, consecutiveFailures: 0 });
		return {
			state,
			store: { subscribe: state.subscribe, refetch: vi.fn(() => Promise.resolve()), invalidate: vi.fn(), peek: vi.fn() },
		};
	};
	const api: Record<string, unknown> = {};
	return {
		page: writable({ url: new URL('http://router/subscriptions') }),
		subs: polling<unknown>([]),
		groups: polling<unknown>([]),
		availability: writable<'loading' | 'available' | 'firc' | 'not-installed'>('available'),
		triggerDelayCheck: vi.fn(() => Promise.resolve()),
		api: new Proxy(api, {
			get: (target, key: string) => (target[key] ??= vi.fn(() => new Promise(() => {}))),
		}),
	};
});

vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/subscriptions', () => ({ subscriptionsStore: h.subs.store, subscriptionGroupsStore: h.groups.store }));
vi.mock('$lib/stores/subscriptionsAvailability', () => ({ subscriptionsAvailable: { subscribe: h.availability.subscribe } }));
vi.mock('$lib/stores/singbox', async (orig) => ({
	...(await orig<typeof import('$lib/stores/singbox')>()),
	triggerDelayCheck: h.triggerDelayCheck,
}));
// Баннер и мастер проверяются своими тестами.
vi.mock('$lib/components/singbox', () => ({ SingboxInstallBanner: () => {} }));
vi.mock('$lib/components/subscriptions/AddTunnelWizard.svelte', () => ({ default: () => {} }));

vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));

import Page from './+page.svelte';

const sub = (over: Partial<Subscription> = {}): Subscription =>
	({
		id: 's1',
		label: 'MyVPN',
		url: 'https://x/sub',
		mode: 'selector',
		enabled: true,
		refreshHours: 24,
		activeMember: 'a',
		selectorTag: 'sel',
		proxyIndex: 1,
		members: [{ tag: 'a', label: 'Alpha', protocol: 'vless', server: 'a.example.com', port: 443 }],
		memberTags: ['a'],
		orphanTags: [],
		...over,
	}) as unknown as Subscription;

function headings(): string[] {
	return screen.queryAllByRole('heading', { level: 2 }).map((el) => el.textContent?.trim() ?? '');
}

beforeEach(() => {
	vi.clearAllMocks();
	h.availability.set('available');
	h.subs.state.update((s) => ({ ...s, data: [sub()] }));
});

describe('«Подписки»: страница', () => {
	it('firc владеет маршрутизацией — пояснение, разделов нет', async () => {
		h.availability.set('firc');
		render(Page);
		expect(await screen.findByText('Подписки недоступны: маршрутизацией управляет AWGM Route')).toBeTruthy();
		expect(headings()).toEqual([]);
	});

	it('sing-box не установлен — пояснение, разделов нет', async () => {
		h.availability.set('not-installed');
		render(Page);
		expect(await screen.findByText('Подписки работают через sing-box — установите его')).toBeTruthy();
		expect(headings()).toEqual([]);
	});

	it('доступность грузится — загрузка, без разделов и без волны задержек', async () => {
		h.availability.set('loading');
		render(Page);
		expect(await screen.findByText('Загружаем подписки...')).toBeTruthy();
		expect(headings()).toEqual([]);
		await new Promise((r) => setTimeout(r, 300));
		expect(h.triggerDelayCheck).not.toHaveBeenCalled();
	});

	it('список не загрузился — ошибка вместо разделов', async () => {
		h.subs.state.update((s) => ({ ...s, data: null, status: 'error', error: 'boom' }));
		render(Page);
		expect(await screen.findByText('boom')).toBeTruthy();
		expect(headings()).toEqual([]);
	});

	it('доступны — раздел «Источники» с подпиской и раздел «Группы серверов»', async () => {
		render(Page);
		await waitFor(() => expect(headings().some((t) => t.startsWith('Источники'))).toBe(true));
		expect(headings().some((t) => t.startsWith('Группы серверов'))).toBe(true);
		expect(screen.getByText('MyVPN')).toBeTruthy();
	});

	it('ничего не совпало — «Ничего не найдено»', async () => {
		render(Page);
		await screen.findByText('MyVPN');
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'zzz' } });
		expect(await screen.findByText('Ничего не найдено')).toBeTruthy();
		expect(headings()).toEqual([]);
	});

	it('волна задержек — одна при открытии, ввод в поиск её не повторяет', async () => {
		h.subs.state.update((s) => ({
			...s,
			data: [sub(), sub({ id: 's2', label: 'Other', activeMember: 'b', members: [{ tag: 'b', label: 'Bravo' }] as never, memberTags: ['b'] }), sub({ id: 's3', label: 'Off', enabled: false, activeMember: 'c', members: [{ tag: 'c' }] as never })],
		}));
		render(Page);
		await waitFor(() => expect(h.triggerDelayCheck).toHaveBeenCalledTimes(2), { timeout: 2000 });
		expect(h.triggerDelayCheck.mock.calls.map((c) => (c as unknown[])[0]).sort()).toEqual(['a', 'b']);

		const search = screen.getByRole('searchbox');
		for (const q of ['m', 'my', 'zzz', 'bravo', '']) await fireEvent.input(search, { target: { value: q } });
		await new Promise((r) => setTimeout(r, 500));
		expect(h.triggerDelayCheck).toHaveBeenCalledTimes(2);
	});

	it('авторежим: волна ждёт живой активный и меряет его, а не сохранённый', async () => {
		const api = h.api;
		api.getSubscriptionActiveNow = vi.fn(() => new Promise((r) => setTimeout(() => r({ now: 'b' }), 300)));
		h.subs.state.update((s) => ({
			...s,
			data: [sub({ mode: 'urltest', members: [{ tag: 'a' }, { tag: 'b' }] as never, memberTags: ['a', 'b'] })],
		}));
		try {
			render(Page);
			await waitFor(() => expect(h.triggerDelayCheck).toHaveBeenCalledTimes(1), { timeout: 2000 });
			expect(h.triggerDelayCheck).toHaveBeenCalledWith('b');
		} finally {
			delete api.getSubscriptionActiveNow;
		}
	});

	it('авторежим: перечитанный список с тем же набором не перезапускает опрос активного', async () => {
		const api = h.api;
		const now = vi.fn(() => Promise.resolve({ now: 'a' }));
		api.getSubscriptionActiveNow = now;
		const auto = () => sub({ mode: 'urltest' });
		h.subs.state.update((s) => ({ ...s, data: [auto()] }));
		try {
			render(Page);
			await waitFor(() => expect(now).toHaveBeenCalledTimes(1));
			h.subs.state.update((s) => ({ ...s, data: [auto()] }));
			await new Promise((r) => setTimeout(r, 50));
			expect(now).toHaveBeenCalledTimes(1);
			h.subs.state.update((s) => ({ ...s, data: [auto(), sub({ id: 's2', mode: 'fallback' })] }));
			await waitFor(() => expect(now).toHaveBeenCalledTimes(3));
		} finally {
			delete api.getSubscriptionActiveNow;
		}
	});

	it('авторежим: живой активный не пришёл — волна через 3 с по сохранённому', async () => {
		h.subs.state.update((s) => ({ ...s, data: [sub({ mode: 'fallback' })] }));
		render(Page);
		await new Promise((r) => setTimeout(r, 1000));
		expect(h.triggerDelayCheck).not.toHaveBeenCalled();
		await waitFor(() => expect(h.triggerDelayCheck).toHaveBeenCalledWith('a'), { timeout: 3500 });
		expect(h.triggerDelayCheck).toHaveBeenCalledTimes(1);
	});
});
