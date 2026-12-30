import { entry, NOW } from '$lib/utils/checks.test-helper';
import type { CardTone } from '$lib/api/card';
import { rustSource } from '$lib/test-utils/rustSource';
import type { AutoswapRow, StatusCode, TunnelCheck, TunnelStatus } from './api';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { warpRows, type WarpRow } from './rows';

const state = parseState(STATE_DONE);

export { entry, NOW };

/** Все состояния — из самого модуля: код, слова и цвет. */
export const STATUSES: TunnelStatus[] = Array.from(
	rustSource('awgm-mod-freevpn/src/tunnel_status.rs').matchAll(/Code::(\w+) => \("(.+)", "(.+)", Tone::(\w+)\)/g),
	([, code, ru, en, tone]) => ({
		code: code.replace(/(?!^)[A-Z]/g, '_$&').toLowerCase() as StatusCode,
		tone: tone.toLowerCase() as CardTone,
		text: { ru, en },
	}),
);
export const status = (code: StatusCode): TunnelStatus => STATUSES.find((s) => s.code === code)!;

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

/** Строка подключения из записанных ответов модуля; ядро отвечает, что оно работает. */
export function row(over: Partial<WarpRow> = {}): WarpRow {
	const { targets } = parseTargets(TARGETS);
	const core = {
		id: 't-plcaaa',
		name: 'WARP HEL',
		wan: 'auto' as const,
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
