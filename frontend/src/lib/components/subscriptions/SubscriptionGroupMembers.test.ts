import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { singboxProxies } from '$lib/stores/singboxProxies';
import type { SingboxProxyGroup, SubscriptionGroup } from '$lib/types';
import OutboundsCompact from '../sb-router/OutboundsCompact.svelte';
import SubscriptionGroupsSection from './SubscriptionGroupsSection.svelte';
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
	vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe('aggregate group members', () => {
	it('links both entry points to the same group page', async () => {
		vi.spyOn(api, 'listSubscriptionGroups').mockResolvedValue([group]);
		render(SubscriptionGroupsSection, { subscriptions: [] });
		render(OutboundsCompact, {
			outbounds: [{ tag: group.tag, type: 'selector', source: 'subscription' }],
			groups: [group], onEdit: vi.fn(),
		});
		const name = m.subscriptions_groups_servers({ label: group.label });
		await vi.waitFor(() => expect(screen.getAllByRole('button', { name })).toHaveLength(2));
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
		expect(notify).toHaveBeenCalled();
		expect(memberRow('Bravo').getByText(m.subscriptions_member_active())).toBeTruthy();
	});

	it('shows each completed delay and cancels outstanding requests', async () => {
		singboxProxies.applyMutationResponse([live]);
		let pending: AbortSignal | undefined;
		vi.spyOn(api, 'singboxDelayCheck').mockImplementation((tag, signal) => {
			if (tag === 'sub-a') return Promise.resolve({ tag, delay: 17 });
			pending = signal;
			return new Promise((_, reject) => signal?.addEventListener('abort', () => reject(new Error('aborted'))));
		});
		showGroup();
		await fireEvent.click(screen.getByRole('button', { name: m.subscriptions_bandwidth_check_delays() }));
		expect(await memberRow('Alpha').findByText('17ms')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.common_stop() }));
		expect(pending?.aborted).toBe(true);
	});

	it('shows configured servers when the engine is offline', () => {
		singboxProxies.applyMutationResponse([]);
		showGroup();
		expect(memberRow('Alpha').queryByText(m.subscriptions_list_activate_btn())).toBeNull();
		expect(screen.getByRole('button', { name: m.subscriptions_bandwidth_check_delays() }).hasAttribute('disabled')).toBe(true);
	});
});
