import { describe, expect, it } from 'vitest';
import { phaseForClose, retriesAtOnce, windowSize, wsUrl, type Phase } from './protocol';

describe('terminal protocol', () => {
	it('wsUrl: первое подключение — без sid и have', () => {
		const url = wsUrl({ protocol: 'http:', host: '192.168.1.1:2222' }, { client: 'abc_DEF-1', cols: 80, rows: 24, takeover: false });
		expect(url).toBe('ws://192.168.1.1:2222/api/m/terminal/ws?client=abc_DEF-1&cols=80&rows=24&takeover=0');
	});

	it('wsUrl: wss при https, sid и have, перехват', () => {
		const url = wsUrl(
			{ protocol: 'https:', host: 'r.example' },
			{ client: 'client-A', sid: '0a1b', have: 0, cols: 120, rows: 40, takeover: true },
		);
		expect(url).toBe('wss://r.example/api/m/terminal/ws?client=client-A&sid=0a1b&have=0&cols=120&rows=40&takeover=1');
	});

	it('wsUrl: значения кодируются', () => {
		const url = wsUrl({ protocol: 'http:', host: 'h' }, { client: 'a&b=c d', cols: 80, rows: 24, takeover: false });
		expect(new URL(url).searchParams.get('client')).toBe('a&b=c d');
		expect(new URL(url).searchParams.get('cols')).toBe('80');
	});

	it.each<[number, boolean, Phase]>([
		[1000, true, 'ended'],
		[1000, false, 'lost'],
		[1001, false, 'lost'],
		[1003, false, 'lost'],
		[1005, false, 'lost'],
		[1006, false, 'lost'],
		// Выход уже назван, а Close потерялся: сеанса всё равно нет.
		[1006, true, 'ended'],
		[1009, false, 'lost'],
		[1011, false, 'lost'],
		[4001, false, 'taken'],
		[4002, false, 'closed'],
		[4003, false, 'elsewhere'],
		[4004, false, 'noLogin'],
	])('phaseForClose(%i, %s) — %s', (code, sawExit, want) => {
		expect(phaseForClose(code, sawExit)).toBe(want);
	});

	it('windowSize: не больше, чем принимает модуль; неизмеренный экран — null', () => {
		expect(windowSize({ cols: 80, rows: 24 })).toEqual({ cols: 80, rows: 24 });
		expect(windowSize({ cols: 640, rows: 24 })).toEqual({ cols: 500, rows: 24 });
		expect(windowSize({ cols: 80, rows: 270 })).toEqual({ cols: 80, rows: 200 });
		expect([undefined, { cols: NaN, rows: 24 }, { cols: 80, rows: NaN }].map(windowSize)).toEqual([null, null, null]);
	});

	it('retriesAtOnce: только обрыв без кода', () => {
		const codes = [1000, 1001, 1003, 1005, 1006, 1009, 1011, 4001, 4002, 4003, 4004];
		expect(codes.filter(retriesAtOnce)).toEqual([1006]);
	});
});
