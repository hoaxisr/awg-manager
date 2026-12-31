import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { awgTags } from '$lib/stores/awgTags';
import { singboxTunnels } from '$lib/stores/singbox';
import { notifications } from '$lib/stores/notifications';
import type { Subscription } from '$lib/types';
import SubscriptionSettingsTab from './SubscriptionSettingsTab.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

beforeEach(() => {
	vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
	vi.spyOn(api, 'singboxRouterListBindableInterfaces').mockResolvedValue([]);
	awgTags.applyMutationResponse([{ tag: 'awg-nl', label: 'Нидерланды', kind: 'managed', iface: 'opkgtun0' }]);
	singboxTunnels.applyMutationResponse([]);
});
afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const sub = (extra: Partial<Subscription>): Subscription => ({
	id: 'one', label: 'Provider', url: '', path: '', isInline: true, isFile: false, headers: [],
	refreshHours: 0, lastFetched: '', selectorTag: 'sel', inboundTag: 'in', listenPort: 1080,
	proxyIndex: -1, memberTags: [], members: [], orphanTags: [], activeMember: '', enabled: true,
	mode: 'selector', ...extra,
});
const save = () => fireEvent.click(screen.getAllByRole('button', { name: m.common_save() })[0]);

it('сохранение без правки выхода шлёт прежний выход', async () => {
	const update = vi.spyOn(api, 'updateSubscription').mockResolvedValue(sub({}));
	render(SubscriptionSettingsTab, { subscription: sub({ detour: 'awg-nl' }), onUpdated: () => {} });
	await save();
	expect(update).toHaveBeenCalledWith('one', expect.objectContaining({ detour: 'awg-nl', bindInterface: '' }));
});

it('выбор выхода вместо привязки уходит одним запросом', async () => {
	const update = vi.spyOn(api, 'updateSubscription').mockResolvedValue(sub({}));
	render(SubscriptionSettingsTab, { subscription: sub({ bindInterface: 'eth3' }), onUpdated: () => {} });
	await fireEvent.click(screen.getByRole('button', { name: new RegExp(m.singbox_via_label()) }));
	await fireEvent.click(screen.getByRole('option', { name: /Нидерланды/ }));
	await save();
	expect(update).toHaveBeenCalledWith('one', expect.objectContaining({ detour: 'awg-nl', bindInterface: '' }));
});

it('отказ по выходу — человеческим текстом', async () => {
	vi.spyOn(api, 'updateSubscription').mockRejectedValue(
		Object.assign(new Error('bad'), { body: { code: 'DETOUR_TARGET_INVALID' } }),
	);
	const error = vi.spyOn(notifications, 'error');
	render(SubscriptionSettingsTab, { subscription: sub({}), onUpdated: () => {} });
	await save();
	await vi.waitFor(() => expect(error).toHaveBeenCalledWith(m.singbox_detour_target_invalid()));
});
