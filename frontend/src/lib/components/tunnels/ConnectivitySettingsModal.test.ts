import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({
	getTunnel: vi.fn(),
	notifications: { error: vi.fn(), success: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
vi.mock('$lib/api/client', () => ({ api: { getTunnel: h.getTunnel } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: h.notifications }));

import ConnectivitySettingsModal from './ConnectivitySettingsModal.svelte';

afterEach(() => cleanup());

describe('ConnectivitySettingsModal', () => {
	it('настройки не загрузились — названа причина', async () => {
		h.getTunnel.mockRejectedValue(new TypeError('Failed to fetch'));
		render(ConnectivitySettingsModal, { props: { open: true, tunnelId: 't1', onclose: () => {}, onSaved: () => {} } });
		await waitFor(() => expect(h.notifications.error).toHaveBeenCalledOnce());
		const text = String(h.notifications.error.mock.calls[0][0]);
		expect(text).toContain('Не удалось загрузить настройки');
		expect(text).toContain('панель не отвечает');
	});
});
