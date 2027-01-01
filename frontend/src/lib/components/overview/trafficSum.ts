// Что складывает карточка «Трафик» на «Обзоре» и что она говорит о том, что посчитано внутри другой строки.
import type { TrafficProxy } from '$lib/api/system';
import { m } from '$lib/i18n';
import { split } from '$lib/stores/traffic.svelte';

interface Row {
	id: string;
	name: string;
	through?: string;
}

/** `own` — включённые туннели. `ids` — ряды общей суммы: вышедший через одну из них второй раз не считается. */
export function trafficSum(own: Row[], proxies: TrafficProxy[]): { ids: string[]; note: string } {
	const { lines, folded } = split<Row>([...own, ...proxies]);
	const ids = lines.map((l) => l.id);
	if (folded.length === 0) return { ids, note: '' };
	if (folded.length > 1) {
		const names = folded.map((f) => m.overview_traffic_quoted({ name: f.row.name })).join(', ');
		return { ids, note: m.overview_traffic_via_many({ names }) };
	}
	const [{ row, host }] = folded;
	const isProxy = (r: Row) => proxies.some((p) => p.id === r.id);
	const say = !isProxy(row)
		? m.overview_traffic_tunnel_via_tunnel
		: isProxy(host)
			? m.overview_traffic_via_proxy
			: m.overview_traffic_via_tunnel;
	return { ids, note: say({ name: row.name, host: host.name }) };
}
