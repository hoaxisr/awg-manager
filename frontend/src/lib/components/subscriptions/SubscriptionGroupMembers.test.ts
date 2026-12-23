import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { applyDelay, singboxDelayHistory } from '$lib/stores/singbox';
import { singboxProxies } from '$lib/stores/singboxProxies';
import type { SingboxProxyGroup, SubscriptionGroup } from '$lib/types';
import OutboundsCompact from '../sb-router/OutboundsCompact.svelte';
import SubscriptionGroupMembers from './SubscriptionGroupMembers.svelte';

const group: SubscriptionGroup = {
	id: '123',
	tag: 'eu-custom',
	label: 'Europe',
	mode: 'selector',
	enabled: true,
	inboundTag: 'eu-in',
	listenPort: 11002,
	proxyIndex: -1,
	useSubscriptionIds: ['sub'],
	memberCount: 2,
	members: [
		{ tag: 'sub-b', label: 'Bravo' },
		{ tag: 'sub-a', label: 'Alpha' },
	],
};

const live: SingboxProxyGroup = {
	tag: group.tag,
	type: 'selector',
	now: 'sub-b',
	members: [
		{ tag: 'sub-a', type: 'vless', lastDelay: 48 },
		{ tag: 'sub-b', type: 'trojan' },
	],
};

function memberRow(name: string) {
	return within(screen.getByText(name).closest('.member-list-line')!);
}

function showGroup() {
	return render(SubscriptionGroupMembers, { group, details: new Map() });
}

beforeEach(() => {
	singboxDelayHistory.set(new Map());
	vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe('aggregate group members', () => {
	it('links the outbounds entry point to the group page', async () => {
		render(OutboundsCompact, {
			outbounds: [{ tag: group.tag, type: 'selector', source: 'subscription' }],
			groups: [group], onEdit: vi.fn(),
		});
		const name = m.subscriptions_groups_servers({ label: group.label });
		await vi.waitFor(() => expect(screen.getAllByRole('button', { name })).toHaveLength(1));
		for (const link of screen.getAllByRole('button', { name })) {
			expect(link.getAttribute('href')).toBe('/subscriptions/groups/123');
		}
	});

	it('sorts by server name and switches the aggregate by tag', async () => {
		singboxProxies.applyMutationResponse([live]);
		const select = vi.spyOn(api, 'singboxRouterSelectProxy').mockResolvedValue();
		vi.spyOn(singboxProxies, 'invalidate').mockImplementation(() => {
			singboxProxies.applyMutationResponse([{ ...live, now: 'sub-a' }]);
		});
		showGroup();
		expect(screen.getAllByText(/^(Alpha|Bravo)$/).map(node => node.textContent)).toEqual(['Alpha', 'Bravo']);
		const activate = memberRow('Alpha').getByRole('button', { name: m.subscriptions_list_activate_aria({ name: 'Alpha' }) });
		await fireEvent.click(activate);
		expect(select).toHaveBeenCalledWith({ group: group.tag, member: 'sub-a' });
		expect(memberRow('Alpha').getByText(m.subscriptions_member_active())).toBeTruthy();
	});

	it('preserves the current selection on failure', async () => {
		singboxProxies.applyMutationResponse([live]);
		vi.spyOn(api, 'singboxRouterSelectProxy').mockRejectedValue(new Error('Clash offline'));
		const notify = vi.spyOn(notifications, 'error').mockReturnValue('test-notification');
		showGroup();
		await fireEvent.click(memberRow('Alpha').getByRole('button', { name: m.subscriptions_list_activate_aria({ name: 'Alpha' }) }));
		expect(notify).toHaveBeenCalledWith('Не удалось выбрать: роутер вернул ошибку', { details: 'Clash offline' });
		expect(memberRow('Bravo').getByText(m.subscriptions_member_active())).toBeTruthy();
	});

	it('shows each completed delay and cancels outstanding requests', async () => {
		applyDelay('sub-a', 48);
		singboxProxies.applyMutationResponse([live]);
		let pending: AbortSignal | undefined;
		vi.spyOn(api, 'singboxDelayCheck').mockImplementation((tag, signal) => {
			if (tag === 'sub-a') return Promise.resolve({ tag, delay: 17 });
			pending = signal;
			return new Promise((_, reject) => signal?.addEventListener('abort', () => reject(new Error('aborted'))));
		});
		showGroup();
		await fireEvent.click(screen.getByRole('button', { name: m.subscriptions_bandwidth_check_delays() }));
		expect(await memberRow('Alpha').findByText(m.tunnels_state_delay_ms({ ms: 17 }))).toBeTruthy();
		const summary = within(screen.getByTitle(m.subscriptions_list_min_delay_hint()));
		expect(summary.getByText('17 ms')).toBeTruthy();
		applyDelay('sub-b', 100);
		expect(await memberRow('Bravo').findByText(m.tunnels_state_delay_ms({ ms: 100 }))).toBeTruthy();
		expect(summary.getByText('17 ms')).toBeTruthy();
		applyDelay('sub-a', 31);
		expect(await memberRow('Alpha').findByText(m.tunnels_state_delay_ms({ ms: 31 }))).toBeTruthy();
		expect(summary.getByText('31 ms')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.common_stop() }));
		expect(pending?.aborted).toBe(true);
	});

	it('keeps a delay event received while the HTTP check is in flight', async () => {
		singboxProxies.applyMutationResponse([live]);
		vi.spyOn(api, 'singboxDelayCheck').mockImplementation(async (tag) => {
			if (tag === 'sub-a') applyDelay(tag, 23);
			return { tag, delay: 0 };
		});
		showGroup();
		const check = screen.getByRole('button', { name: m.subscriptions_bandwidth_check_delays() });
		await fireEvent.click(check);
		await screen.findByRole('button', { name: m.subscriptions_bandwidth_check_delays() });
		expect(memberRow('Alpha').getByText(m.tunnels_state_delay_ms({ ms: 23 }))).toBeTruthy();
		expect(within(screen.getByTitle(m.subscriptions_list_min_delay_hint())).getByText('23 ms')).toBeTruthy();
	});

	it('uses a single-server check for both the row and the group minimum', async () => {
		singboxProxies.applyMutationResponse([live]);
		applyDelay('sub-a', 48);
		vi.spyOn(api, 'singboxDelayCheck').mockResolvedValue({ tag: 'sub-a', delay: 0 });
		showGroup();
		await fireEvent.click(memberRow('Alpha').getByText(m.tunnels_state_delay_ms({ ms: 48 })));
		expect(await memberRow('Alpha').findByText(m.tunnels_state_delay_timeout())).toBeTruthy();
		expect(within(screen.getByTitle(m.subscriptions_list_min_delay_hint())).getByText('—')).toBeTruthy();
	});

	it('shares a pending row check with the batch and can stop the batch independently', async () => {
		singboxProxies.applyMutationResponse([live]);
		let finish!: (result: { tag: string; delay: number }) => void;
		const pending = new Promise<{ tag: string; delay: number }>(resolve => { finish = resolve; });
		const check = vi.spyOn(api, 'singboxDelayCheck').mockImplementation(tag =>
			tag === 'sub-a' ? pending : Promise.resolve({ tag, delay: 0 }));
		showGroup();
		await fireEvent.click(memberRow('Alpha').getByText(m.tunnels_state_delay_ms({ ms: 48 })));
		await fireEvent.click(screen.getByRole('button', { name: m.subscriptions_bandwidth_check_delays() }));
		expect(check).toHaveBeenCalledTimes(2);
		await fireEvent.click(screen.getByRole('button', { name: m.common_stop() }));
		await screen.findByRole('button', { name: m.subscriptions_bandwidth_check_delays() });
		finish({ tag: 'sub-a', delay: 75 });
		expect(await memberRow('Alpha').findByText(m.tunnels_state_delay_ms({ ms: 75 }))).toBeTruthy();
	});

	it('shows configured servers when the engine is offline', () => {
		singboxProxies.applyMutationResponse([]);
		showGroup();
		expect(memberRow('Alpha').queryByText(m.subscriptions_list_activate_btn())).toBeNull();
		expect(screen.getByRole('button', { name: m.subscriptions_bandwidth_check_delays() }).hasAttribute('disabled')).toBe(true);
	});
});
