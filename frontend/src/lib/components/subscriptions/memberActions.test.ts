import { describe, it, expect, vi, beforeEach } from 'vitest';
import { pickActiveMember, excludeMembers, removeMember } from './memberActions';
import type { Subscription } from '$lib/types';

const h = vi.hoisted(() => ({
	api: {
		setSubscriptionActiveMember: vi.fn().mockResolvedValue(undefined),
		excludeSubscriptionMembers: vi.fn().mockResolvedValue({}),
		removeSubscriptionMember: vi.fn().mockResolvedValue({}),
	},
	invalidate: vi.fn(),
}));

vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/subscriptions', () => ({ subscriptionsStore: { invalidate: h.invalidate } }));

const sub = (mode: string) => ({ id: 's1', mode, activeMember: 'a' }) as unknown as Subscription;

beforeEach(() => vi.clearAllMocks());

describe('memberActions', () => {
	it('urltest: API не зовётся, false', async () => {
		expect(await pickActiveMember(sub('urltest'), 'b')).toBe(false);
		expect(h.api.setSubscriptionActiveMember).not.toHaveBeenCalled();
	});

	it('selector: зовёт API, true', async () => {
		expect(await pickActiveMember(sub('selector'), 'b')).toBe(true);
		expect(h.api.setSubscriptionActiveMember).toHaveBeenCalledWith('s1', 'b');
	});

	it('exclude и remove инвалидируют стор', async () => {
		await excludeMembers(sub('selector'), ['b']);
		expect(await removeMember(sub('selector'), 'b')).toBe('ok');
		expect(h.invalidate).toHaveBeenCalledTimes(2);
	});

	it('remove: null от API — «deleted»', async () => {
		h.api.removeSubscriptionMember.mockResolvedValueOnce(null);
		expect(await removeMember(sub('selector'), 'b')).toBe('deleted');
	});
});
