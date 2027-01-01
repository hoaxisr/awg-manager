import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SwapRecord } from './api';
import { historyRows, serverPlace, swapsText } from './history';
import { auto } from './rows.test-helper';

const at = (iso: string) => new Date(iso).getTime() / 1000;
const swap = (over: Partial<SwapRecord> = {}): SwapRecord => ({
	at: at('2026-12-25T18:36:00'),
	auto: true,
	cause: 'no_link',
	oldEndpoint: '162.159.192.1:2408',
	newEndpoint: '162.159.192.2:500',
	oldColo: 'HEL',
	colo: 'FRA',
	pingMs: 41,
	verdict: 'works',
	...over,
});
const now = { colo: 'FRA', endpoint: '162.159.192.2:500', unchecked: false };
const rows = (...swaps: SwapRecord[]) => historyRows(auto({ total: swaps.length, swaps }), now, 'ru');

beforeEach(() => {
	vi.useFakeTimers();
	vi.setSystemTime(new Date('2026-12-25T20:00:00'));
});
afterEach(() => {
	vi.useRealTimers();
});

describe('history', () => {
	it('the row counts all swaps and dates the last one', () => {
		expect(swapsText(auto())).toBe('ещё не было');
		expect(swapsText(auto({ total: 7, swaps: [swap()] }))).toBe('7 всего, последняя сегодня в 18:36');
		expect(swapsText(auto({ total: 7, swaps: [swap({ at: at('2026-12-24T09:05:00') })] }))).toBe('7 всего, последняя 24 декабря в 09:05');
		expect(swapsText(auto({ total: 1, swaps: [swap({ at: at('2025-12-24T09:05:00') })] }))).toContain('2025');
	});

	it('tells when, where, why and how it ended', () => {
		expect(rows(swap())[0]).toEqual({
			when: 'Сегодня, 18:36',
			from: { text: 'Хельсинки', address: false },
			to: { text: 'Франкфурт', address: false },
			why: 'Не отвечал',
			outcome: { dot: 'success', text: 'Работает, 41 мс' },
		});
		expect(rows(swap({ cause: 'skipped_place' }))[0].why).toBe('Переехал в пропускаемый город');
		expect(rows(swap({ cause: 'not_warp' }))[0].why).toBe('WARP не работал');
		expect(rows(swap({ cause: undefined, slowMs: 240 }))[0].why).toBe('Долго отвечал: 240 мс');
		expect(rows(swap({ auto: false, cause: undefined, verdict: undefined }))[0]).toMatchObject({
			why: 'Сменили вручную',
			outcome: { dot: null, text: '41 мс' },
		});
	});

	it('names the city the server moved to when it is known', () => {
		const why = (over: Partial<SwapRecord>) => rows(swap({ cause: 'skipped_place', ...over }))[0].why;
		expect(why({ movedTo: 'DME' })).toBe('Переехал: Москва');
		expect(why({ movedTo: 'ZZZ' })).toBe('Переехал: ZZZ');
		expect(why({})).toBe('Переехал в пропускаемый город');
		expect(why({ movedTo: 'DME', cause: 'no_link' })).toBe('Не отвечал');
	});

	it('a swap without a verdict is being checked, a closed one never will be', () => {
		const text = (over: Partial<SwapRecord>) => rows(swap(over))[0].outcome.text;
		expect(text({ verdict: 'not_working' })).toBe('Не заработал');
		expect(text({ verdict: undefined })).toBe('Проверяем');
		expect(text({ verdict: undefined, closed: true })).toBe('Сменили раньше, чем проверили');
		// Проверка стоит — итога ждать не от кого, а известный остаётся.
		const stopped = (over: Partial<SwapRecord>) => historyRows(auto({ total: 1, swaps: [swap(over)] }), { ...now, unchecked: true }, 'ru')[0].outcome.text;
		expect(stopped({ verdict: undefined })).toBe('Не проверили');
		expect(stopped({})).toBe('Работает, 41 мс');
	});

	it('an unknown place is the address without the port', () => {
		expect(rows(swap({ colo: '' }))[0].to).toEqual({ text: '162.159.192.2', address: true });
		expect(rows(swap({ oldColo: undefined }))[0].from).toEqual({ text: '162.159.192.1', address: true });
		expect(serverPlace('', '[2606:4700:d0::a29f:c001]:2408', 'ru').text).toBe('[2606:4700:d0::a29f:c001]');
	});

	it('an empty search stands at its time and names the server of that time', () => {
		const search = (iso: string, total = 2) => {
			const swaps = [
				swap({ oldColo: 'ARN', colo: 'FRA' }),
				swap({ at: at('2026-12-24T09:05:00'), oldColo: 'HEL', colo: 'ARN' }),
			];
			const lastAttempt = { at: at(iso), cause: 'no_link' as const, result: 'empty' as const, errorCode: '' };
			const table = historyRows(auto({ total, swaps, lastAttempt }), now, 'ru');
			const i = table.findIndex((r) => r.to === null);
			return [i, table[i].from?.text];
		};
		expect(search('2026-12-25T19:40:00')).toEqual([0, 'Франкфурт']);
		expect(search('2026-12-25T10:00:00')).toEqual([1, 'Стокгольм']);
		expect(search('2026-12-21T10:00:00')).toEqual([2, 'Хельсинки']);
		// Были и другие смены, их уже не видно: какая шла за поиском, неизвестно.
		expect(search('2026-12-21T10:00:00', 45)).toEqual([2, undefined]);
		expect(search('2026-12-25T10:00:00', 45)).toEqual([1, 'Стокгольм']);
	});

	it('a fresh empty search is the first row', () => {
		const attempt = { at: at('2026-12-25T19:40:00'), cause: 'no_link' as const, errorCode: 'freevpn.no_working_attempt' };
		const table = (result: 'empty' | 'cancelled') =>
			historyRows(auto({ total: 1, swaps: [swap()], lastAttempt: { ...attempt, result } }), now, 'ru');
		expect(table('empty')).toHaveLength(2);
		expect(table('empty')[0]).toEqual({
			when: 'Сегодня, 19:40',
			from: { text: 'Франкфурт', address: false },
			to: null,
			why: 'Не отвечал',
			outcome: { dot: 'error', text: 'Другой не нашёлся' },
		});
		expect(table('cancelled')).toHaveLength(1);
	});
});
