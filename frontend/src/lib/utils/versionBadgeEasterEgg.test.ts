import { beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { experimentalSettingsUnlocked } from '$lib/stores/experimentalSettingsUnlocked';
import {
	handleVersionBadgeClick,
	resetVersionBadgeEasterEggForTests,
	VERSION_EASTER_EGG_CLICKS,
} from './versionBadgeEasterEgg';

vi.mock('$lib/stores/notifications', () => ({
	notifications: {
		info: vi.fn(),
		success: vi.fn(),
	},
}));

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

import { notifications } from '$lib/stores/notifications';
import { goto } from '$app/navigation';

describe('handleVersionBadgeClick', () => {
	beforeEach(() => {
		resetVersionBadgeEasterEggForTests();
		experimentalSettingsUnlocked.set(false);
		vi.clearAllMocks();
	});

	it('ignores clicks outside settings', () => {
		handleVersionBadgeClick({ hasUpdate: true, onSettingsPage: false });
		expect(goto).not.toHaveBeenCalled();
		expect(notifications.info).not.toHaveBeenCalled();
	});

	it('opens the update block on settings when update is available', () => {
		handleVersionBadgeClick({ hasUpdate: true, onSettingsPage: true });
		expect(goto).toHaveBeenCalledExactlyOnceWith('/settings#awgm-update', { keepFocus: true, replaceState: true });
	});

	it('shows countdown from the 7th click', () => {
		for (let i = 0; i < 6; i += 1) {
			handleVersionBadgeClick({ hasUpdate: false, onSettingsPage: true });
		}
		expect(notifications.info).not.toHaveBeenCalled();

		handleVersionBadgeClick({ hasUpdate: false, onSettingsPage: true });
		expect(notifications.info).toHaveBeenCalledWith('Осталось кликнуть ещё 3 раза');
	});

	it('unlocks experimental settings on the 10th click', () => {
		for (let i = 0; i < VERSION_EASTER_EGG_CLICKS; i += 1) {
			handleVersionBadgeClick({ hasUpdate: false, onSettingsPage: true });
		}
		expect(get(experimentalSettingsUnlocked)).toBe(true);
		expect(notifications.success).toHaveBeenCalledWith('Экспериментальные настройки разблокированы');
	});

	it('unlocks pink ponies on the 5th click', () => {
		for (let i = 0; i < 5; i += 1) {
			handleVersionBadgeClick({ hasUpdate: false, onSettingsPage: true });
		}
		expect(notifications.success).toHaveBeenCalledWith('🦄✨ Секретный раздел «Страна розовых пони» разблокирован в разделе «Система»!');
	});

});
