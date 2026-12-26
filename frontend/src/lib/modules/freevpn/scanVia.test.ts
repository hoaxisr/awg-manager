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

	it('does not call a connection gone when the list of connections was not read', () => {
		expect(scanViaLabel('ppp7', [])).toBe('Не удалось прочитать список подключений');
		expect(scanViaLabel('ppp7', [{ name: 'opkgtun3', label: 'WARP HEL', kind: 'warp', up: true }])).toBe('Не удалось прочитать список подключений');
	});
});
