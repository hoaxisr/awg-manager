import { describe, it, expect, vi } from 'vitest';

vi.hoisted(() => {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: (query: string) => ({ matches: false, media: query, addEventListener: () => {}, removeEventListener: () => {} }),
	});
});
import { render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import SettingsGeneralTab from './SettingsGeneralTab.svelte';

describe('SettingsGeneralTab', () => {
	it('язык, формат даты, перезапуск и внешний вид — по одному разу', () => {
		render(SettingsGeneralTab);
		for (const label of [m.settings_language_label(), m.settings_date_format_label(), m.settings_page_restart_label(), m.settings_theme_title()]) {
			expect(screen.getAllByText(label)).toHaveLength(1);
		}
	});
});
