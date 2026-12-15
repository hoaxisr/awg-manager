import { describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

const getSettings = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/client', () => ({ api: { getSettings } }));

import { reloadSettings, settings } from './settings';

describe('reloadSettings', () => {
	it('keeps the last loaded settings when a later load fails', async () => {
		getSettings.mockRejectedValueOnce(new Error('offline'));
		expect(await reloadSettings()).toBeNull();

		getSettings.mockResolvedValueOnce({ authEnabled: true });
		await reloadSettings();

		getSettings.mockRejectedValueOnce(new Error('offline'));
		expect(await reloadSettings()).toEqual({ authEnabled: true });
		expect(get(settings)).toEqual({ authEnabled: true });
	});
});
