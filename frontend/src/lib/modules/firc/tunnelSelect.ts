// Как выбирать узел: смена порядка тянет за собой то, чего `fircd` иначе не примет (tconfig.c).
import type { TunnelBandwidth, TunnelConfig } from './tunnelTypes';

/** Файл замера по умолчанию: без него `fircd` проверку скорости не включит. */
export const SPEED_URL = 'https://speed.cloudflare.com/__down?bytes=25000000';
export const SLOW_MBPS = 50;

// `base` — сохранённое: возврат к его порядку и проверке скорости берёт его значения, а не заводские.

/** Свой срок ответа, если его не меняли руками, `fircd` подбирает под порядок. */
function timeoutOf(t: TunnelConfig, from: number, to: number, base: TunnelConfig | null, back: boolean) {
	const own = back ? base?.advanced?.timeout : t.advanced?.timeout === from ? to : t.advanced?.timeout;
	return own === t.advanced?.timeout ? undefined : { advanced: { ...t.advanced, timeout: own } };
}

/** Порядок по списку: проверка скорости живёт только при «с наименьшей задержкой». */
export function byOrder(t: TunnelConfig, base: TunnelConfig | null = null): Partial<TunnelConfig> {
	const back = !!base && (base.select ?? 'order') === 'order';
	return {
		select: back ? base.select : 'order',
		failback: back ? base.failback : true,
		selectedCheckInterval: back ? base.selectedCheckInterval : 0,
		tolerance: back ? base.tolerance : 50,
		idleTimeout: back ? base.idleTimeout : undefined,
		bandwidth: undefined,
		...timeoutOf(t, 5, 8, base, back),
	};
}

export function byLatency(t: TunnelConfig, base: TunnelConfig | null = null): Partial<TunnelConfig> {
	const back = base?.select === 'latency';
	return {
		select: 'latency',
		failback: false,
		...(back && {
			selectedCheckInterval: base.selectedCheckInterval,
			tolerance: base.tolerance,
			idleTimeout: base.idleTimeout,
			bandwidth: base.bandwidth,
		}),
		...timeoutOf(t, 8, 5, base, back),
	};
}

/**
 * «Избегать медленных узлов»: включение переводит и порядок на задержку. `moved` — порядок перевело именно оно,
 * тогда выключение возвращает и его.
 */
export function setSlow(t: TunnelConfig, on: boolean, base: TunnelConfig | null = null, moved = false): Partial<TunnelConfig> {
	if (!on) return moved ? byOrder(t, base) : { bandwidth: undefined };
	const bandwidth: TunnelBandwidth = base?.bandwidth ?? { url: SPEED_URL, strategy: 'qualify', minMbps: SLOW_MBPS };
	return { ...(t.select !== 'latency' && byLatency(t, base)), bandwidth };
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
