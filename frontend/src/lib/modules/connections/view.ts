// Подписи и счёт страницы «Соединения»: то, что не зависит от запросов.
import { m } from '$lib/i18n';
import type { Missing, Route, Row, Summary } from './api';

export const connKey = (r: Row) => `${r.proto} ${r.src}:${r.srcPort} ${r.dst}:${r.dstPort}`;

/** `192.0.2.1:443`, `[2001:db8::1]:443`; без порта (ICMP) — только адрес. */
export const hostPort = (host: string, port: number) =>
	port ? `${host.includes(':') ? `[${host}]` : host}:${port}` : host;

export const killable = (r: Row) => r.proto === 'tcp' || r.proto === 'udp';

export function routeName(r: Route): string {
	if (r.kind === 'direct') return m.m_connections_direct();
	return r.kind === 'local' ? m.m_connections_router() : r.name;
}

/** Приписка после названия маршрута. */
export function routeSub(r: Route): string {
	if (r.kind === 'tunnel') return m.m_connections_kind_tunnel();
	if (r.kind === 'direct') return r.name;
	return r.kind === 'local' ? m.m_connections_kind_local() : '';
}

/** Одной строкой: у провайдеров имя общее, различает их описание. */
export const routeLabel = (r: Route) => (r.kind === 'direct' ? `${routeName(r)} · ${r.name}` : routeName(r));

/** Чего не получено; про компонент сказано, только когда он стоит. */
export function missingParts(missing: Missing[], installed: string[]): string[] {
	const owner: Partial<Record<Missing, string>> = { groups: 'firc', sites: 'shoes' };
	const words: Record<Missing, () => string> = {
		routes: m.m_connections_missing_routes,
		clients: m.m_connections_missing_clients,
		rules: m.m_connections_missing_rules,
		groups: m.m_connections_missing_groups,
		peers: m.m_connections_missing_peers,
		sites: m.m_connections_missing_sites,
	};
	return missing.filter((x) => !owner[x] || installed.includes(owner[x])).map((x) => words[x]?.()).filter((x) => x !== undefined);
}

/** Сводка снимка без разорванного соединения: модуль её заново не считает. */
export function without(s: Summary, r: Row): Summary {
	const kind = r.proto === 'tcp' || r.proto === 'udp' ? r.proto : 'icmp';
	const less = <T extends { bytesIn: number; bytesOut: number }>(x: T): T => ({
		...x,
		bytesIn: Math.max(0, x.bytesIn - r.bytesIn),
		bytesOut: Math.max(0, x.bytesOut - r.bytesOut),
	});
	return {
		...less(s),
		total: Math.max(0, s.total - 1),
		protocols: { ...s.protocols, [kind]: Math.max(0, s.protocols[kind] - 1) },
		routes: s.routes.map((x) => (x.key === r.route ? { ...less(x), count: Math.max(0, x.count - 1) } : x)),
	};
}
