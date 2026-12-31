// Живые данные строки «Обзор» → Туннели: время работы и скорость. У подключающегося и выключенного
// их нет.
import type { TrafficOut } from '$lib/api/system';
import type { Tunnel } from '$lib/api/tunnels';
import { current } from '$lib/stores/traffic.svelte';
import { formatBitRate, formatUptimeClock } from '$lib/utils/format';

/** «1 дн. 04:12:07»; `now` — часы роутера, мс. */
export function uptimeText(t: Tunnel, now: number): string {
	return t.upSince === undefined ? '' : formatUptimeClock(now / 1000 - t.upSince);
}

/** Скорость за последний интервал; пусто — истории туннеля нет. */
export function rateText(t: Pick<Tunnel, 'id'>, data: TrafficOut | null): string {
	if (!data?.tunnels[t.id]) return '';
	const { rx, tx } = current(data, [t.id]);
	return `↓ ${formatBitRate(rx)} ↑ ${formatBitRate(tx)}`;
}
