// Что складывает карточка «Трафик» на «Обзоре» и что она говорит о прокси внутри туннелей.
import type { TrafficProxy } from '$lib/api/system';
import { m } from '$lib/i18n';
import { split } from '$lib/stores/traffic.svelte';

/** `own` — включённые туннели. `ids` — ряды общей суммы: прокси внутри одной из них второй раз не считается. */
export function trafficSum(own: { id: string; name: string }[], proxies: TrafficProxy[]): { ids: string[]; note: string } {
	const { lines, folded } = split<{ id: string; name: string; through?: string }>([...own, ...proxies]);
	const ids = lines.map((l) => l.id);
	if (folded.length === 0) return { ids, note: '' };
	if (folded.length > 1) {
		const names = folded.map((f) => m.overview_traffic_quoted({ name: f.row.name })).join(', ');
		return { ids, note: m.overview_traffic_via_many({ names }) };
	}
	const [{ row, host }] = folded;
	const say = proxies.some((p) => p.id === host.id) ? m.overview_traffic_via_proxy : m.overview_traffic_via_tunnel;
	return { ids, note: say({ name: row.name, host: host.name }) };
}
