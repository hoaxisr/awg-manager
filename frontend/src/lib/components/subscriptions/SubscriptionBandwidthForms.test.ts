import { vi } from 'vitest';
import '@testing-library/jest-dom/vitest';

// Сторы темы при импорте обращаются к matchMedia — в jsdom его нет.
vi.hoisted(() => {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: (query: string) => ({
			matches: false,
			media: query,
			addEventListener: () => {},
			removeEventListener: () => {},
			addListener: () => {},
			removeListener: () => {},
		}),
	});
});
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { bandwidthCheck, bandwidthSamples, formatBandwidth } from '$lib/stores/memberBandwidth.svelte';
import { singboxStatus } from '$lib/stores/singbox';
import type { SingboxStatus, Subscription } from '$lib/types';
import AddTunnelWizard from './AddTunnelWizard.svelte';
import SubscriptionMemberList from './SubscriptionMemberList.svelte';
import MemberBandwidthButton from './MemberBandwidthButton.svelte';
import SubscriptionSettingsTab from './SubscriptionSettingsTab.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

function engine(capabilities: string[]) {
	const status: SingboxStatus = {
		installed: true, running: true, tunnelCount: 0, proxyComponent: true,
		ndmsProxyEnabled: true, requiredVersion: '51', updateAvailable: false, capabilities,
	};
	singboxStatus.applyMutationResponse(status);
}

const defaults = { url: '', minKbps: 1000, maxBytes: 262144, timeoutSec: 8, intervalSec: 300 };

beforeEach(() => engine(['bandwidth-test-v1']));
afterEach(() => {
	bandwidthCheck.tag = '';
	bandwidthSamples.clear();
	vi.restoreAllMocks();
});

const subscription = (bandwidthTest?: typeof defaults): Subscription => ({
	id: 'one', label: 'Provider', url: '', path: '', isInline: true, isFile: false, headers: [],
	refreshHours: 0, lastFetched: '', selectorTag: 'sel', inboundTag: 'in', listenPort: 1080,
	proxyIndex: -1, memberTags: [], members: [], orphanTags: [], activeMember: '', enabled: true,
	mode: 'urltest', urlTest: { url: 'https://example.org/204', intervalSec: 60, toleranceMs: 50, bandwidthTest },
});

it('wizard sends the enabled bandwidth test with an automatic mode', async () => {
	const create = vi.spyOn(api, 'createSubscription').mockRejectedValue(new Error('stop'));
	render(AddTunnelWizard, { open: true, preselect: 'inline' });
	await fireEvent.input(screen.getByPlaceholderText(/^vless:\/\/\.\.\./), {
		target: { value: 'vless://aaaaaaaa-bbbb-cccc-dddd-000000000001@h.example:443?security=tls#a' },
	});
	await fireEvent.click(screen.getByRole('radio', { name: new RegExp(m.subscriptions_form_mode_urltest_title()) }));
	expect(screen.queryByLabelText(m.subscriptions_bandwidth_min())).toBeNull();
	await fireEvent.click(screen.getByLabelText(m.subscriptions_bandwidth_enable()));
	expect(screen.getByLabelText(m.subscriptions_bandwidth_min())).toBeVisible();
	await fireEvent.click(screen.getByRole('button', { name: m.common_create() }));
	await waitFor(() => expect(create).toHaveBeenCalledOnce());
	expect(create.mock.calls[0][0].urlTest?.bandwidthTest).toEqual(defaults);
});

it('settings tab saves edited bandwidth values and clears them when unchecked', async () => {
	const update = vi.spyOn(api, 'updateSubscription').mockResolvedValue(subscription());
	render(SubscriptionSettingsTab, { subscription: subscription({ ...defaults, url: 'https://example.org/f' }), onUpdated: vi.fn() });
	expect(screen.getByLabelText(m.subscriptions_bandwidth_url())).toBeVisible();
	await fireEvent.input(screen.getByLabelText(m.subscriptions_bandwidth_min()), { target: { value: '2500' } });
	await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
	await waitFor(() => expect(update).toHaveBeenCalledOnce());
	expect(update.mock.calls[0][1].urlTest?.bandwidthTest).toEqual({ ...defaults, url: 'https://example.org/f', minKbps: 2500 });
	await fireEvent.click(screen.getByLabelText(m.subscriptions_bandwidth_enable()));
	expect(screen.queryByLabelText(m.subscriptions_bandwidth_min())).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
	await waitFor(() => expect(update).toHaveBeenCalledTimes(2));
	expect(update.mock.calls[1][1].urlTest?.bandwidthTest).toBeUndefined();
});

it('an engine without the capability cannot enable the check but can clear a saved one', async () => {
	engine([]);
	const view = render(SubscriptionSettingsTab, { subscription: subscription(), onUpdated: vi.fn() });
	const box = view.getByLabelText(m.subscriptions_bandwidth_enable()) as HTMLInputElement;
	expect(box.disabled).toBe(true);
	expect(view.getByText(m.subscriptions_bandwidth_hint())).toBeTruthy();
	view.unmount();
	render(SubscriptionSettingsTab, { subscription: subscription(defaults), onUpdated: vi.fn() });
	expect(screen.getByLabelText(m.subscriptions_bandwidth_enable()).hasAttribute('disabled')).toBe(false);
});

it('member button is hidden without the capability and blocked while any check runs', async () => {
	engine([]);
	const hidden = render(MemberBandwidthButton, { tag: 'a', name: 'Alpha' });
	expect(hidden.queryByRole('button')).toBeNull();
	hidden.unmount();
	engine(['bandwidth-test-v1']);
	bandwidthCheck.tag = 'other';
	const view = render(MemberBandwidthButton, { tag: 'a', name: 'Alpha' });
	const button = view.getByRole('button') as HTMLButtonElement;
	expect(button.disabled).toBe(true);
	expect(button.getAttribute('aria-busy')).not.toBe('true');
	bandwidthCheck.tag = 'a';
	await waitFor(() => expect(button.getAttribute('aria-busy')).toBe('true'));
});

it('keeps rate and time separate and distinguishes slow, timed out and failed checks', async () => {
	const at = Date.now() - 13 * 60_000;
	bandwidthSamples.set('a', { kbps: 2499, at });
	const view = render(MemberBandwidthButton, { tag: 'a', name: 'Alpha', minKbps: 2500 });
	const button = view.getByRole('button') as HTMLButtonElement;
	expect(button.textContent?.trim()).toBe(formatBandwidth(2499));
	expect(button.title).toContain('2499');
	expect(button.title).toContain('2500');
	expect(button.title).toContain('13');
	expect(button.classList.contains('tier-slow')).toBe(true);
	await view.rerender({ tag: 'a', name: 'Alpha', minKbps: 2499 });
	expect(button.classList.contains('tier-ok')).toBe(true);
	bandwidthSamples.set('a', { error: 'timeout', at });
	await waitFor(() => expect(button.textContent?.trim()).toBe(m.subscriptions_bandwidth_timeout_short()));
	bandwidthSamples.set('a', { error: 'failed', at });
	await waitFor(() => expect(button.textContent?.trim()).toBe(m.subscriptions_bandwidth_failed_short()));
	expect(button.classList.contains('tier-fail')).toBe(true);
});

it('summarizes the whole subscription while filtering and updates after a failed recheck', async () => {
	const members = ['a', 'b'].map(tag => ({ tag, server: tag, protocol: 'socks', port: 1080 }));
	const at = Date.now();
	bandwidthSamples.set('a', { kbps: 0, at });
	bandwidthSamples.set('b', { kbps: 3800, at });
	bandwidthSamples.set('unrelated', { kbps: 99000, at });
	const view = render(SubscriptionMemberList, {
		members: [members[0]], allMembers: members, effectiveActiveMember: null,
		switching: null, layout: 'list', minDelayMs: 119,
	});
	const max = view.getByTitle(m.subscriptions_list_max_speed_hint());
	expect(max.textContent).toContain(formatBandwidth(3800));
	const min = view.getByTitle(m.subscriptions_list_min_delay_hint());
	expect(min.textContent).toContain('119 ms');
	expect(min.textContent).not.toContain(m.subscriptions_list_min_delay_hint());
	bandwidthSamples.set('b', { error: 'timeout', at });
	await waitFor(() => expect(max.textContent).toContain(formatBandwidth(0)));
	bandwidthSamples.clear();
	await waitFor(() => expect(max.textContent).toContain('—'));
});
