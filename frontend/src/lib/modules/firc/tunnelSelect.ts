// Как выбирать узел: смена порядка тянет за собой то, чего `fircd` иначе не примет (tconfig.c).
import type { TunnelBandwidth, TunnelConfig } from './tunnelTypes';

/** Файл замера по умолчанию: без него `fircd` проверку скорости не включит. */
export const SPEED_URL = 'https://speed.cloudflare.com/__down?bytes=25000000';
export const SLOW_MBPS = 50;

/** Порядок по списку: проверка скорости живёт только при «с наименьшей задержкой». */
export function byOrder(t: TunnelConfig): Partial<TunnelConfig> {
	return {
		select: 'order',
		failback: true,
		selectedCheckInterval: 0,
		tolerance: 50,
		idleTimeout: undefined,
		bandwidth: undefined,
		...(t.advanced?.timeout === 5 && { advanced: { ...t.advanced, timeout: 8 } }),
	};
}

export function byLatency(t: TunnelConfig): Partial<TunnelConfig> {
	return {
		select: 'latency',
		failback: false,
		...(t.advanced?.timeout === 8 && { advanced: { ...t.advanced, timeout: 5 } }),
	};
}

/** «Избегать медленных узлов»: включение переводит и порядок на задержку. */
export function setSlow(t: TunnelConfig, on: boolean): Partial<TunnelConfig> {
	if (!on) return { bandwidth: undefined };
	const bandwidth: TunnelBandwidth = { url: SPEED_URL, strategy: 'qualify', minMbps: SLOW_MBPS };
	return { ...(t.select !== 'latency' && byLatency(t)), bandwidth };
}

/** Порог скорости; поле пустое — порога нет, остаётся проверка как есть. */
export function setMinimum(t: TunnelConfig, minMbps: number | undefined): Partial<TunnelConfig> {
	return t.bandwidth ? { bandwidth: { ...t.bandwidth, strategy: 'qualify', minMbps } } : {};
}

/** Поля, смена которых перезапускает туннель и рвёт соединения. */
const RUN_FIELDS = [
	'device',
	'enable',
	'active',
	'by',
	'interval',
	'silence',
	'failback',
	'select',
	'interrupt',
	'bandwidth',
	'checkUrls',
	'checkStatus',
	'selectedCheckInterval',
	'tolerance',
	'idleTimeout',
	'uplink',
	'advanced',
] as const satisfies readonly (keyof TunnelConfig)[];

export function restarts(saved: TunnelConfig, patch: Partial<TunnelConfig>, same: (a: unknown, b: unknown) => boolean): boolean {
	return saved.enable && RUN_FIELDS.some((f) => f in patch && !same(patch[f], saved[f]));
}
