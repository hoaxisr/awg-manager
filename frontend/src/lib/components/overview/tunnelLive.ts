// Живые данные строки «Обзор» → Туннели: время работы, задержка, скорость. У подключающегося
// и выключенного их нет.
import type { TrafficOut } from '$lib/api/system';
import type { Tunnel } from '$lib/api/tunnels';
import { current } from '$lib/stores/traffic.svelte';
import { formatBitRate, formatUptimeClock } from '$lib/utils/format';
import { latencyText } from '$lib/utils/latencyText';

/** Показан как «Работает» или «Нет связи». */
export const isLive = (t: Tunnel): boolean => t.state === 'running' || (t.state === 'starting' && t.check.state === 'down');

/** «1 дн. 04:12:07 · 42 мс»; `now` — часы роутера, мс. */
export function liveText(t: Tunnel, now: number): string {
	const uptime = t.upSince === undefined ? '' : formatUptimeClock(now / 1000 - t.upSince);
	return [uptime, latencyText(t.check)].filter(Boolean).join(' ·\u00a0');
}

/** Скорость за последний интервал; пусто — истории туннеля нет. */
export function rateText(t: Tunnel, data: TrafficOut | null): string {
	if (!data?.tunnels[t.id]) return '';
	const { rx, tx } = current(data, [t.id]);
	return `↓ ${formatBitRate(rx)} ↑ ${formatBitRate(tx)}`;
}
