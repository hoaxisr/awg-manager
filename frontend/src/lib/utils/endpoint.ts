import { m } from '$lib/i18n';
import { isIPv4, isIPv6 } from '$lib/utils/cidr';

/** Whether a server connect host is empty (WAN fallback) or a valid IP/domain. */
export function isValidEndpointHost(val: string): boolean {
	const trimmed = val.trim();
	if (!trimmed) return true;
	if (isIPv4(trimmed) || isIPv6(trimmed.replace(/^\[(.*)\]$/, '$1'))) return true;
	if (/^([a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?\.)+([a-z]{2,}|xn--[a-z0-9-]*[a-z0-9])$/i.test(trimmed)) return true;
	return false;
}

/** Имя KeenDNS, если его берёт генератор .conf (прямой доступ); иначе пусто. */
export function directKeenDns(server: { keenDnsDomain?: string; keenDnsDirect?: boolean } | null | undefined): string {
	return server?.keenDnsDirect ? (server.keenDnsDomain ?? '') : '';
}

/** Mirrors backend managed.ClientEndpointHost + WAN fallback for UI preview. */
export function resolveClientEndpointHost(
	storedEndpoint: string,
	keenDnsDomain: string,
	wanIP: string,
): string {
	const trimmed = storedEndpoint.trim();
	if (trimmed) return trimmed;
	const keen = keenDnsDomain.trim();
	if (keen) return keen;
	return wanIP.trim();
}

export function emptyEndpointDescription(keenDnsDomain: string): string {
	if (keenDnsDomain.trim()) {
		return m.endpoint_empty_keendns();
	}
	return m.endpoint_empty_wan_ip();
}

export function emptyEndpointPlaceholder(
	keenDnsDomain: string,
	wanIP: string,
	loadingWanIP = false,
): string {
	if (loadingWanIP) return m.servers_edit_wan_detecting();
	const keen = keenDnsDomain.trim();
	if (keen) return keen;
	return wanIP.trim() || 'WAN IP';
}

/** IPv6 в Endpoint .conf — в скобках, иначе host:port не разобрать. */
export function bracketIPv6Host(host: string): string {
	return isIPv6(host) ? `[${host}]` : host;
}

/**
 * host:port для показа. Порт 0 — у сервера только диапазоны портов (mieru
 * с одним port-range): «:0» вводил бы в заблуждение, показываем один хост.
 */
export function formatHostPort(host: string, port: number): string {
	return port ? `${host}:${port}` : host;
}
