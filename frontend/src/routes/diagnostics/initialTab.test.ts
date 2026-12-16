import { describe, expect, it } from 'vitest';
import { initialDiagnosticsTab } from './initialTab';

describe('initialDiagnosticsTab', () => {
	it('старая ссылка на «Окружение» открывает отчёт', () => {
		expect(initialDiagnosticsTab('about')).toBe('checks');
	});

	it('известные вкладки открываются как есть', () => {
		expect(initialDiagnosticsTab('checks')).toBe('checks');
		expect(initialDiagnosticsTab('dns')).toBe('dns');
	});

	it('без параметра — журнал', () => {
		expect(initialDiagnosticsTab(null)).toBe('logs');
	});
});
