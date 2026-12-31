// Живые данные строки «Обзор» → Туннели: время работы и скорость. У подключающегося и выключенного
// их нет.
import type { TrafficOut } from '$lib/api/system';
import type { Tunnel } from '$lib/api/tunnels';
import { rateText as volumeText } from '$lib/components/tunnels/sections/awgRows';
import { counters, current } from '$lib/stores/traffic.svelte';
import { formatBitRate, formatUptimeClock } from '$lib/utils/format';

/** «1 дн. 04:12:07»; `now` — часы роутера, мс. */
export function uptimeText(t: Tunnel, now: number): string {
	return t.upSince === undefined ? '' : formatUptimeClock(now / 1000 - t.upSince);
}

/** Скорость за последний интервал и объём по рядам `ids` вместе, строками «↓ … ↑ …». */
export function liveText(data: TrafficOut | null, ids: string[]): { rate: string; volume: string } {
	const now = current(data, ids);
	const bytes = counters(data, ids);
	return { rate: `↓ ${formatBitRate(now.rx)} ↑ ${formatBitRate(now.tx)}`, volume: volumeText(bytes.rx, bytes.tx) };
}

/** Скорость за последний интервал; пусто — истории туннеля нет. */
export function rateText(t: Pick<Tunnel, 'id'>, data: TrafficOut | null): string {
	return data?.tunnels[t.id] ? liveText(data, [t.id]).rate : '';
}
