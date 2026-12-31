import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';
import type { SubscriptionGroup } from '$lib/types';

const group = {
	id: 'g1',
	label: 'Европа',
	tag: 'agg-g1',
	mode: 'selector',
	useSubscriptionIds: [],
	enabled: true,
	memberCount: 2,
	members: [],
} as unknown as SubscriptionGroup;

const api = vi.hoisted(() => ({
	listSubscriptionGroups: vi.fn(),
	deleteSubscriptionGroup: vi.fn(),
	updateSubscriptionGroup: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import SubscriptionGroupsSection from './SubscriptionGroupsSection.svelte';
import { outboundReferenced } from '$lib/stores/outboundReferenced';

const refused = () =>
	Promise.reject(
		Object.assign(new Error('tunnel_referenced'), {
			details: { tunnelId: 'g1', deviceProxy: true, routerRules: [], routerOther: [] },
		}),
	);

describe('сводная группа, которую использует прокси', () => {
	beforeEach(() => {
		outboundReferenced.close();
		api.listSubscriptionGroups.mockResolvedValue([group]);
		render(SubscriptionGroupsSection, { props: { subscriptions: [] } });
	});

	it('отказ в удалении открывает окно со ссылками', async () => {
		api.deleteSubscriptionGroup.mockImplementation(refused);
		await fireEvent.click(await screen.findByLabelText('Удалить группу Европа'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Удалить' }));

		await waitFor(() => expect(get(outboundReferenced)?.entityLabel).toBe('Сводная группа'));
		expect(get(outboundReferenced)?.name).toBe('Европа');
		expect(get(outboundReferenced)?.details.deviceProxy).toBe(true);
	});

	it('отказ в выключении открывает то же окно, код ошибки в форму не попадает', async () => {
		api.updateSubscriptionGroup.mockImplementation(refused);
		await fireEvent.click(await screen.findByLabelText('Изменить группу Европа'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Сохранить' }));

		await waitFor(() => expect(get(outboundReferenced)?.name).toBe('Европа'));
		expect(screen.queryByText('tunnel_referenced')).toBeNull();
	});
});
