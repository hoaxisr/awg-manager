import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';
import SubscriptionMembersTab from './SubscriptionMembersTab.svelte';
import type { Subscription } from '$lib/types';

const h = vi.hoisted(() => ({
	api: { setSubscriptionActiveMember: vi.fn().mockResolvedValue(undefined) },
}));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const sub = {
	id: 's1',
	label: 'Sub',
	mode: 'urltest',
	activeMember: 'a',
	members: [
		{ tag: 'a', label: 'Alpha', protocol: 'vless', server: 'a.example.com', port: 443 },
		{ tag: 'b', label: 'Bravo', protocol: 'trojan', server: 'b.example.com', port: 8443 },
	],
	memberTags: ['a', 'b'],
	orphanTags: [],
} as unknown as Subscription;

describe('SubscriptionMembersTab', () => {
	it('urltest: выбор сервера не зовёт API и не включает «переключаем»', async () => {
		render(SubscriptionMembersTab, { props: { subscription: sub, onUpdated: vi.fn(), layout: 'list' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Активировать сервер Bravo' }));
		expect(h.api.setSubscriptionActiveMember).not.toHaveBeenCalled();
		expect(screen.queryByText('переключаем...')).toBeNull();
	});
});
