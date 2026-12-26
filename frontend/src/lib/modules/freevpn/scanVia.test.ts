import { describe, expect, it } from 'vitest';
import { scanViaLabel } from './scanVia';

describe('scanViaLabel', () => {
	const routes = [{ name: 'ppp0', label: 'Ростелеком', kind: 'wan' as const, up: true }];
	it('names the chosen connection and says when it is gone or down', () => {
		expect(scanViaLabel(undefined, routes)).toBe('Основное подключение');
		expect(scanViaLabel('ppp0', routes)).toBe('Ростелеком');
		expect(scanViaLabel('ppp0', [{ ...routes[0], up: false }])).toBe('Ростелеком — не работает');
		expect(scanViaLabel('ppp7', routes)).toBe('Выбранного подключения больше нет');
	});
});
