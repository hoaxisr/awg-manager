import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const { api, reloadFircAll } = vi.hoisted(() => ({
	api: {
		fircGetStatus: vi.fn().mockResolvedValue({ selected: true, running: true }),
		fircGetDaemonSettings: vi.fn().mockResolvedValue({}),
		fircGetExt: vi.fn().mockResolvedValue(null),
		fircGetInterfaces: vi.fn().mockResolvedValue([]),
		fircGetGroups: vi.fn().mockResolvedValue([]),
		fircGetTunnelsState: vi.fn().mockResolvedValue([]),
		fircStop: vi.fn().mockResolvedValue({}),
	},
	reloadFircAll: vi.fn().mockResolvedValue(undefined),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	return {
		reloadFircAll,
		fircInterfaceProbeResults: writable({}),
		fircProbeResults: writable({}),
		fircTunnelsState: writable([]),
	};
});
vi.mock('$lib/stores/singboxRouter', () => ({ singboxRouter: { reloadSettings: vi.fn().mockResolvedValue(undefined) } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));
vi.mock('$lib/stores/storeRegistry', () => ({ onResourceInvalidated: () => () => {} }));

import FircSettingsPanel from './FircSettingsPanel.svelte';
import { m } from '$lib/i18n';

afterEach(cleanup);

describe('FircSettingsPanel', () => {
	// Шапка вкладки читает общий статус: без перечитывания она после «Стопа»
	// из этого окна так и показывала бы «Включён».
	it('«Стоп» перечитывает общее состояние AWGM Route', async () => {
		render(FircSettingsPanel);
		await fireEvent.click(await screen.findByRole('button', { name: m.common_stop() }));
		await waitFor(() => expect(api.fircStop).toHaveBeenCalled());
		await waitFor(() => expect(reloadFircAll).toHaveBeenCalled());
	});
});
