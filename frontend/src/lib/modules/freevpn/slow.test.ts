import { describe, expect, it } from 'vitest';
import type { AutoswapRow } from './api';
import { check, auto, NOW, row, status } from './rows.test-helper';
import { slowness } from './slow';

const TITLE = 'Задержка 210 мс, больше предела 150 мс.';
const HOUR = 'Поищем ещё раз через час.';
const slow = (over: Parameters<typeof check>[0] = {}) =>
	check({ slow: true, last: { at: NOW, ok: true, latencyMs: 210 }, ...over, settings: { maxLatencyMs: 150, ...over.settings } });
const told = (a: Partial<AutoswapRow> = {}, c = slow()) => slowness(row({ check: c, auto: auto(a) }));
const tried = (errorCode: string, result: 'empty' | 'notFaster' | 'cancelled' | 'failed' = 'failed') =>
	told({ lastAttempt: { at: NOW, slowMs: 240, result, errorCode } })?.text;

describe('slowness', () => {
	it('is told only of a working connection whose server the router itself changes', () => {
		expect(told()?.title).toBe(TITLE);
		expect(told({ enabled: false })).toBeNull();
		expect(told({}, slow({ slow: undefined }))).toBeNull();
		expect(told({}, slow({ settings: { maxLatencyMs: undefined } }))).toBeNull();
		for (const code of ['swapping', 'no_link', 'paused', 'off'] as const) {
			expect(slowness(row({ status: status(code), check: slow() }))).toBeNull();
		}
	});

	it('a single failed check does not hide it', () => {
		const silent = slow({ last: { at: NOW, ok: false, cause: 'no_link' } });
		expect(told({}, silent)).toBeNull();
		const lastAttempt = { at: NOW, slowMs: 240, result: 'notFaster' as const, errorCode: 'freevpn.no_faster_server' };
		expect(told({ lastAttempt }, silent)?.title).toBe('Задержка 240 мс, больше предела 150 мс.');
	});

	it('says what the router does about it', () => {
		expect(told({ phase: 'running' })?.text).toMatch(/^Ищем сервер быстрее\. Подключение и маршруты останутся прежними\./);
		expect(told({ phase: 'queued' })?.text).toContain('другому подключению');
		expect(told()?.text).toBe('Сервер быстрее ищем не чаще раза в час.');
		expect(told({ lastAttempt: { at: NOW, cause: 'no_link', result: 'empty', errorCode: '' } })?.text).toBe('Сервер быстрее ищем не чаще раза в час.');
	});

	it('says how the last search ended', () => {
		const kept = `Сервера быстрее не нашлось, оставили нынешний. ${HOUR}`;
		expect(tried('freevpn.no_faster_server', 'notFaster')).toBe(kept);
		expect(tried('freevpn.no_working_attempt', 'empty')).toBe(kept);
		expect(tried('freevpn.ping_failed', 'notFaster')).toBe(`Последний поиск не удался. Не удалось измерить задержку до серверов. ${HOUR}`);
		expect(tried('freevpn.key_in_use')).toMatch(/^Новый поиск прервал бы связь\./);
		expect(tried('', 'cancelled')).toBe('Сервер быстрее ищем не чаще раза в час.');
	});
});
