import { fireEvent, render, waitFor } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import type { SubscriptionGroup } from '$lib/types';
import SubscriptionGroupModal from './SubscriptionGroupModal.svelte';

it('edits saved bandwidth settings and can return a fallback group to latency checks', async () => {
	const bandwidthTest = {
		url: 'https://example.org/sample.bin', minKbps: 1200, maxBytes: 65536,
		timeoutSec: 8, intervalSec: 300,
	};
	const group: SubscriptionGroup = {
		id: 'one', tag: 'backup', label: 'Backup', mode: 'fallback', inboundTag: 'backup-in',
		listenPort: 1080, proxyIndex: -1, enabled: true, useSubscriptionIds: [],
		memberCount: 0, members: [], urlTest: {
			url: 'https://example.org/latency', intervalSec: 60, toleranceMs: 50, bandwidthTest,
		},
	};
	const save = vi.spyOn(api, 'updateSubscriptionGroup').mockResolvedValue(group);
	const view = render(SubscriptionGroupModal, {
		open: true, group, subscriptions: [], onclose: vi.fn(), onsaved: vi.fn(),
	});
	const input = view.getByLabelText(m.subscriptions_bandwidth_min()) as HTMLInputElement;
	expect(input.value).toBe('1200');
	await fireEvent.input(input, { target: { value: '2500' } });
	const form = input.closest('form')!;
	await fireEvent.submit(form);
	await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
	expect(save.mock.calls[0][1].urlTest?.bandwidthTest).toEqual({ ...bandwidthTest, minKbps: 2500 });
	expect(group.urlTest?.bandwidthTest?.minKbps).toBe(1200);
	await fireEvent.click(view.getByLabelText(m.subscriptions_bandwidth_enable()));
	expect(view.queryByLabelText(m.subscriptions_bandwidth_min())).toBeNull();
	await fireEvent.submit(form);
	await waitFor(() => expect(save).toHaveBeenCalledTimes(2));
	expect(save.mock.calls[1][1].urlTest?.bandwidthTest).toBeUndefined();
});
