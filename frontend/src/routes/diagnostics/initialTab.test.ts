import { describe, expect, it } from 'vitest';
import { initialDiagnosticsTab, legacyTabRedirect } from './initialTab';

describe('initialDiagnosticsTab', () => {
	it('старая ссылка на «Окружение» открывает отчёт', () => {
		expect(initialDiagnosticsTab('about')).toBe('checks');
	});

	it('известные вкладки открываются как есть', () => {
		expect(initialDiagnosticsTab('checks')).toBe('checks');
		expect(initialDiagnosticsTab('dns')).toBe('dns');
	});

	it('вкладки keendns больше нет — журнал', () => {
		expect(initialDiagnosticsTab('keendns')).toBe('logs');
	});

	it('без параметра — журнал', () => {
		expect(initialDiagnosticsTab(null)).toBe('logs');
	});
});

describe('legacyTabRedirect', () => {
	// Tabs не знает вкладку about и не пишет адрес, пока тот на ней:
	// без замены клики по вкладкам не меняли бы URL.
	it('about заменяется адресом отчёта', () => {
		expect(legacyTabRedirect('about')).toBe('/diagnostics?tab=checks');
	});

	it('живые вкладки и пустой параметр не трогаются', () => {
		expect(legacyTabRedirect('checks')).toBeNull();
		expect(legacyTabRedirect(null)).toBeNull();
	});
});
