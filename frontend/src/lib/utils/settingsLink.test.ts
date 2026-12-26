import { describe, expect, it } from 'vitest';
import { legacySettingsHref } from './settingsLink';

const at = (path: string) => legacySettingsHref(new URL('http://r' + path));

describe('legacySettingsHref', () => {
	it('переехавшее на «Обновления» уводит туда', () => {
		for (const path of ['?tab=updates', '?tab=components', '#awgm-update', '#downloads', '?highlight=downloads']) {
			expect(at('/settings' + path), path).toBe('/updates');
		}
	});

	it('остальное остаётся на странице настроек', () => {
		for (const path of ['', '?tab=general', '?tab=access', '?tab=system', '?tab=logs', '#logging', '?feedbackFab', '#listen-confirm=abc']) {
			expect(at('/settings' + path), path).toBeNull();
		}
	});
});
