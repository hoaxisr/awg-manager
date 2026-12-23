import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import { writable } from 'svelte/store';

const h = vi.hoisted(() => ({
	api: { updateSubscriptionGroup: vi.fn(), deleteSubscriptionGroup: vi.fn() },
	notify: { error: vi.fn(), success: vi.fn(), warning: vi.fn() },
	goto: vi.fn(),
	invalidate: vi.fn(),
}));

vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/stores/notifications', () => ({ notifications: h.notify }));
vi.mock('$lib/stores/subscriptions', async (orig) => {
	const actual = await orig<typeof import('$lib/stores/subscriptions')>();
	const store = writable({ data: [] as unknown[], status: 'fresh', error: null, lastFetchedAt: 1, consecutiveFailures: 0 });
	return Object.assign({}, actual, { subscriptionGroupsStore: { subscribe: store.subscribe, set: store.set, invalidate: h.invalidate, refetch: h.invalidate } });
});

import { subscriptionGroupsStore } from '$lib/stores/subscriptions';
import ServerGroupsSection from './ServerGroupsSection.svelte';
import type { Subscription, SubscriptionGroup } from '$lib/types';

const group = {
	id: 'g1', label: 'Fast', tag: 'agg-1', mode: 'urltest', enabled: true, listenPort: 7891,
	useSubscriptionIds: ['s1'], memberCount: 5, members: [],
} as unknown as SubscriptionGroup;
const subs = [{ id: 's1', label: 'MyVPN', members: [], memberTags: [] } as unknown as Subscription];

function setState(v: unknown) {
	(subscriptionGroupsStore as unknown as { set: (v: unknown) => void }).set(v);
}

function setGroups(g: SubscriptionGroup[]) {
	setState({ data: g, status: 'fresh', error: null, lastFetchedAt: 1, consecutiveFailures: 0 });
}

beforeEach(() => {
	vi.clearAllMocks();
	setGroups([group]);
});

describe('ServerGroupsSection', () => {
	it('показывает порт и источники', () => {
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		expect(screen.getByText('7891')).toBeTruthy();
		expect(screen.getByText('MyVPN')).toBeTruthy();
	});

	it('переключатель зовёт updateSubscriptionGroup, ошибка уведомляет', async () => {
		h.api.updateSubscriptionGroup.mockRejectedValueOnce(new Error('nope'));
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		await fireEvent.click(screen.getByRole('checkbox'));
		await waitFor(() => expect(h.api.updateSubscriptionGroup).toHaveBeenCalledWith('g1', { enabled: false }));
		await waitFor(() => expect(h.notify.error).toHaveBeenCalledWith('Не удалось выключить «Fast»: роутер вернул ошибку', { details: 'nope' }));
	});

	it('после успешного переключения тумблер занят, пока стор не перечитан', async () => {
		let release = () => {};
		h.invalidate.mockImplementationOnce(() => new Promise<void>((r) => (release = r)));
		h.api.updateSubscriptionGroup.mockResolvedValueOnce({});
		const { container } = render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		await fireEvent.click(screen.getByRole('checkbox'));
		await waitFor(() => expect(h.invalidate).toHaveBeenCalled());
		expect(container.querySelector('.toggle-spinner')).not.toBeNull();
		release();
		await waitFor(() => expect(container.querySelector('.toggle-spinner')).toBeNull());
	});

	it('меню: Открыть, Изменить, Удалить; Открыть ведёт на страницу группы', async () => {
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Действия' }));
		expect(screen.getAllByRole('menuitem').map((e) => e.textContent?.trim())).toEqual(['Открыть', 'Изменить', 'Удалить']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Открыть' }));
		expect(h.goto).toHaveBeenCalledWith('/subscriptions/groups/g1');
	});

	it('удаление зовёт deleteSubscriptionGroup после подтверждения', async () => {
		h.api.deleteSubscriptionGroup.mockResolvedValue(undefined);
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Действия' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		await fireEvent.click((await screen.findAllByRole('button', { name: 'Удалить' })).at(-1)!);
		await waitFor(() => expect(h.api.deleteSubscriptionGroup).toHaveBeenCalledWith('g1'));
	});

	it('поиск без совпадений скрывает раздел', () => {
		render(ServerGroupsSection, { props: { subscriptions: subs, query: 'zzz' } });
		expect(screen.queryByText('Fast')).toBeNull();
	});

	it('поиск находит группу по тегу', () => {
		render(ServerGroupsSection, { props: { subscriptions: subs, query: 'agg-1' } });
		expect(screen.getByText('Fast')).toBeTruthy();
	});

	it('до первой загрузки — «Загрузка…», а не «нет групп»', () => {
		setState({ data: null, status: 'loading', error: null, lastFetchedAt: 0, consecutiveFailures: 0 });
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		expect(screen.getByText('Загрузка…')).toBeTruthy();
		expect(screen.queryByText(/Нет сводных групп/)).toBeNull();
	});

	it('ошибка первой загрузки — причина и «Повторить»', async () => {
		setState({ data: null, status: 'error', error: new Error('boom'), lastFetchedAt: 0, consecutiveFailures: 1 });
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		expect(screen.getByText('Не удалось загрузить группы: роутер вернул ошибку')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(h.invalidate).toHaveBeenCalled();
		expect(screen.queryByText(/Нет сводных групп/)).toBeNull();
	});

	it('смена списка подписок перечитывает группы (счётчики считает сервер), монтирование — нет', async () => {
		const { rerender } = render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		await Promise.resolve();
		expect(h.invalidate).not.toHaveBeenCalled();
		await rerender({ subscriptions: [...subs], query: '' });
		expect(h.invalidate).toHaveBeenCalledTimes(1);
	});

	it('пусто: кнопка «Создать группу» есть и в сером блоке', () => {
		setGroups([]);
		render(ServerGroupsSection, { props: { subscriptions: subs, query: '' } });
		expect(screen.getAllByRole('button', { name: 'Создать группу' })).toHaveLength(2);
	});
});
