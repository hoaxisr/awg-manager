import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { warpRows, type WarpRow } from './view';

const state = parseState(STATE_DONE);

/** Строка подключения из записанных ответов модуля; ядро отвечает, что оно работает. */
export function row(over: Partial<WarpRow> = {}): WarpRow {
	const { targets } = parseTargets(TARGETS);
	const core = { id: 't-plcaaa', enabled: true, state: 'running' as const, handshake: 1798124135, rx: 1690000000, tx: 68200000, stale: false };
	return { ...warpRows(targets, [core], state, [])[0], ...over };
}
