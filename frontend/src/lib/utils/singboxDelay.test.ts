import { describe, it, expect, afterEach } from 'vitest';
import { locale } from '$lib/i18n';
import { singboxDelayFromHistory, singboxDelayState } from './singboxDelay';

afterEach(() => locale.set('ru'));

describe('singboxDelayState', () => {
	it('первый же ноль — fail: бэкенд уже повторил пробу', () => {
		expect(singboxDelayState({ latest: 0, history: [0] })).toBe('fail');
		expect(singboxDelayState({ latest: 0, history: [120, 0] })).toBe('fail');
	});
	it('замер — ok/slow по порогам; нет данных — unknown; остановлен — stopped', () => {
		expect(singboxDelayState({ latest: 120, history: [120] })).toBe('ok');
		expect(singboxDelayState({ latest: 300, history: [300] })).toBe('slow');
		expect(singboxDelayState({ latest: undefined, history: [] })).toBe('unknown');
		expect(singboxDelayState({ latest: 120, history: [120], running: false })).toBe('stopped');
	});
});

describe('singboxDelayFromHistory: подписи локализованы', () => {
	it('по-русски', () => {
		expect(singboxDelayFromHistory([0]).label).toBe('нет ответа');
		expect(singboxDelayFromHistory([120]).label).toBe('120 мс');
		expect(singboxDelayFromHistory([120], { running: false }).label).toBe('Остановлен');
		expect(singboxDelayFromHistory([]).label).toBe('—');
	});
	it('по-английски', () => {
		locale.set('en');
		expect(singboxDelayFromHistory([0]).label).toBe('no response');
		expect(singboxDelayFromHistory([120]).label).toBe('120 ms');
		expect(singboxDelayFromHistory([120], { running: false }).label).toBe('Stopped');
	});
});
