import type { AutoswapRow, CheckEntry, TunnelCheck } from './api';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { warpRows, type WarpRow } from './view';

const state = parseState(STATE_DONE);

/** Время последней проверки во всех заготовках. */
export const NOW = 1798124135;

/** Проверка, которая проходит. */
export const check = ({ settings, ...over }: Partial<Omit<TunnelCheck, 'settings'>> & { settings?: Partial<TunnelCheck['settings']> } = {}): TunnelCheck => ({
	settings: { enabled: true, method: 'http', target: '', intervalSec: 30, failThreshold: 3, excludeColos: ['DME', 'LED'], ...settings },
	state: 'ok',
	fails: 0,
	target: 'http://connectivitycheck.gstatic.com/generate_204',
	last: { at: NOW, ok: true, latencyMs: 41, colo: 'HEL' },
	...over,
});

/** Сервер не отвечает 14 минут. */
export const down = (over: Parameters<typeof check>[0] = {}): TunnelCheck =>
	check({ state: 'down', fails: 28, failingSince: NOW - 14 * 60, last: { at: NOW, ok: false, cause: 'no_link' }, ...over });

export const auto = (over: Partial<AutoswapRow> = {}): AutoswapRow => ({
	tunnelId: 't-plcaaa',
	enabled: true,
	phase: 'idle',
	total: 0,
	swaps: [],
	...over,
});

/** Запись журнала проверок; время идёт за номером. */
export const entry = (n: number, over: Partial<CheckEntry> = {}): CheckEntry => ({
	n,
	id: 't-plcaaa',
	at: NOW + n * 30,
	ok: true,
	latencyMs: 40,
	colo: 'HEL',
	threshold: 3,
	...over,
});

/** Строка подключения из записанных ответов модуля; ядро отвечает, что оно работает. */
export function row(over: Partial<WarpRow> = {}): WarpRow {
	const { targets } = parseTargets(TARGETS);
	const core = {
		id: 't-plcaaa',
		enabled: true,
		state: 'running' as const,
		handshake: NOW,
		rx: 1690000000,
		tx: 68200000,
		stale: false,
		check: check(),
	};
	return { ...warpRows(targets, [core], { ...state, autoswap: [auto()] }, [])[0], ...over };
}
