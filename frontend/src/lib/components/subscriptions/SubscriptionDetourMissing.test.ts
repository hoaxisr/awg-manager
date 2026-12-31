import '@testing-library/jest-dom/vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import type { Subscription, SubscriptionGroup } from '$lib/types';
import SubscriptionGroupsSection from './SubscriptionGroupsSection.svelte';
import SubscriptionMembersTab from './SubscriptionMembersTab.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

beforeEach(() => {
	vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
});
afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

// 422 приходит от любой записи общего слота, не только от сохранения подписки.
const data = { name: 'Provider', target: 'awg-nl' };
const missing = () =>
	Object.assign(new Error('raw'), { body: { code: 'DETOUR_TARGET_MISSING', data } });
const text = () => m.singbox_detour_target_missing(data);

const sub: Subscription = {
	id: 'one', label: 'Provider', url: 'https://x', path: '', isInline: false, isFile: false, headers: [],
	refreshHours: 0, lastFetched: '', selectorTag: 'sel', inboundTag: 'in', listenPort: 1080,
	proxyIndex: -1, memberTags: [], members: [], orphanTags: [], activeMember: '', enabled: true,
	mode: 'selector',
};
const group = {
	id: 'g1', label: 'Европа', tag: 'agg-g1', mode: 'selector', useSubscriptionIds: [],
	enabled: true, memberCount: 0, members: [],
} as unknown as SubscriptionGroup;

it('обновление из источника', async () => {
	vi.spyOn(api, 'refreshSubscription').mockRejectedValue(missing());
	render(SubscriptionMembersTab, { subscription: sub, onUpdated: () => {} });
	await fireEvent.click(screen.getByRole('button', { name: m.subscriptions_members_refresh_now() }));
	expect(await screen.findByText(text())).toBeInTheDocument();
});

it('добавление сервера', async () => {
	vi.spyOn(api, 'addSubscriptionMember').mockRejectedValue(missing());
	render(SubscriptionMembersTab, { subscription: { ...sub, isInline: true, url: '' }, onUpdated: () => {} });
	await fireEvent.click(screen.getByRole('button', { name: m.subscriptions_members_add_server() }));
	await fireEvent.input(screen.getByPlaceholderText(/vless:/), { target: { value: 'vless://x' } });
	await fireEvent.click(screen.getByRole('button', { name: m.common_add() }));
	expect(await screen.findByText(text())).toBeInTheDocument();
});

it('сохранение и удаление сводной группы', async () => {
	vi.spyOn(api, 'listSubscriptionGroups').mockResolvedValue([group]);
	vi.spyOn(api, 'updateSubscriptionGroup').mockRejectedValue(missing());
	vi.spyOn(api, 'deleteSubscriptionGroup').mockRejectedValue(missing());
	const toast = vi.spyOn(notifications, 'error');
	render(SubscriptionGroupsSection, { subscriptions: [] });

	await fireEvent.click(await screen.findByTitle(m.subscriptions_groups_edit()));
	await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
	expect(await screen.findByText(text())).toBeInTheDocument();
	await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));

	await fireEvent.click(screen.getByTitle(m.subscriptions_groups_delete()));
	await fireEvent.click(await screen.findByRole('button', { name: m.common_delete() }));
	await vi.waitFor(() => expect(toast).toHaveBeenCalledWith(text()));
});
