import { describe, expect, it } from 'vitest';
import { mergeChecks, stats, strip, summary } from './checks';
import { entry } from './checks.test-helper';

const fail = { ok: false, latencyMs: undefined, colo: undefined, cause: 'no_link' as const };
const pause = { ...fail, threshold: 0, transition: 'paused' as const };

describe('strip', () => {
	it('marks a changed server and keeps 20', () => {
		const bars = strip(
			Array.from({ length: 25 }, (_, i) => entry(i, i === 22 ? { serverChanged: true } : {})),
			'ru',
		);
		expect(bars.map((b) => b.key)).toEqual(Array.from({ length: 20 }, (_, i) => i + 5));
		expect(bars.filter((b) => b.serverChanged).map((b) => b.key)).toEqual([22]);
		expect(bars.find((b) => b.key === 22)?.text).toContain('сменили сервер');
	});

	it('skips pauses', () => {
		const bars = strip([entry(1), entry(2, pause), entry(3, { ...fail, transition: 'paused' }), entry(4, fail)], 'ru');
		expect(bars.map((b) => [b.key, b.kind])).toEqual([
			[1, 'ok'],
			[4, 'fail'],
		]);
	});

	it('tells slow from responding and a failure from both', () => {
		const at = (latencyMs: number) => strip([entry(1, { latencyMs })], 'ru')[0];
		expect([65, 140, 141].map((ms) => at(ms).kind)).toEqual(['ok', 'ok', 'slow']);
		expect(at(20).height).toBeLessThan(at(140).height);
		expect(at(5000).height).toBeLessThan(strip([entry(1, fail)], 'ru')[0].height);
	});

	it('names the time, the outcome and the city of a check', () => {
		const text = (over: Parameters<typeof entry>[1]) => strip([entry(1, over)], 'ru')[0].text.replace(/^\d\d:\d\d — /, '');
		expect(text({})).toBe('40 мс, Хельсинки');
		expect(text({ latencyMs: 210 })).toBe('210 мс, медленно, Хельсинки');
		expect(text(fail)).toBe('нет ответа');
		expect(text({ ok: false, colo: 'DME', cause: 'skipped_place' })).toBe('пропускаемый город, Москва');
		expect(text({ ok: false, cause: 'not_warp' })).toBe('WARP не работает, Хельсинки');
	});
});

describe('mergeChecks', () => {
	it('drops repeats and keeps the order of time after a restart of the numbering', () => {
		const known = [entry(900, { at: 10 }), entry(901, { at: 20 })];
		expect(mergeChecks(known, [entry(901, { at: 20 }), entry(3, { at: 30 })]).map((e) => e.n)).toEqual([900, 901, 3]);
	});
});

describe('stats', () => {
	it('ignore failures in latency but count them in percent', () => {
		const s = stats([entry(1, { latencyMs: 40 }), entry(2, { latencyMs: 60 }), entry(3, fail), entry(4, pause)]);
		expect(s).toEqual({ okPct: 67, avg: 50, min: 40, max: 60, slow: 0, cities: ['HEL'] });
		// Ответ из пропускаемого города — неудача, хотя время у него есть.
		expect(stats([entry(1), entry(2, { ok: false, latencyMs: 900, cause: 'skipped_place' })])).toMatchObject({ okPct: 50, avg: 40, max: 40 });
	});

	it('are null without checks', () => {
		expect(stats([])).toBeNull();
		expect(stats([entry(1, pause)])).toBeNull();
	});

	it('are told in words', () => {
		const words = (list: Parameters<typeof stats>[0]) => summary(stats(list)!, 'ru').replace(/\u00a0/g, ' ');
		expect(words([entry(1), entry(2, { latencyMs: 60, colo: 'FRA' })])).toBe(
			'Удачных проверок: 100 %. Задержка от 40 до 60 мс, в среднем 50 мс. Города: Хельсинки, Франкфурт.',
		);
		expect(words([entry(1, fail)])).toBe('Удачных проверок: 0 %.');
		// В таблице медленные отличаются только цветом: счёт — словами.
		expect(words([entry(1), entry(2, { latencyMs: 210 }), entry(3, { ok: false, latencyMs: 900, cause: 'skipped_place' })])).toContain('Медленных: 1.');
	});
});
