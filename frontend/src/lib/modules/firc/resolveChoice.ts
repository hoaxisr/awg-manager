// «DNS группы»: три выбора страницы ↔ `resolve` у `fircd` и адреса серверов ↔ их вид в общем выборе.
import { isIPv4 } from '$lib/utils/cidr';
import { isIPv6Entry } from '$lib/utils/ipFamily';
import type { DnsWay } from '$lib/components/routing/dnsServers';
import type { GroupResolve } from './groupTypes';

export type DnsMode = 'auto' | 'own' | 'off';

/** Чем умеет спрашивать `fircd`, и сколько серверов он держит у группы. */
export const GROUP_DNS_WAYS: readonly DnsWay[] = ['https', 'tls', 'udp'];
export const MAX_DNS = 4;

const FIRST = 'https://1.1.1.1/dns-query';

export const dnsModeOf = (r: GroupResolve = {}): DnsMode => (r.tunnel === false ? 'off' : r.server ? 'own' : 'auto');

/** Выбор «свои» без единого сервера — это «сам выберет», поэтому первый подставлен. */
export function withDnsMode(mode: DnsMode, saved: GroupResolve = {}): GroupResolve {
	const fallback = saved.fallback ?? true;
	if (mode === 'off') return { tunnel: false, server: '', fallback: true };
	return { tunnel: true, server: mode === 'own' ? saved.server || FIRST : '', fallback };
}

/** Обычный сервер у `fircd` записан без начала, а IPv6 с портом — в скобках. */
export function serversOf(text = ''): string[] {
	return text
		.split(',')
		.map((s) => s.trim())
		.filter(Boolean)
		.map((s) => (s.includes('://') ? s : `udp://${isIPv6Entry(s) ? `[${s}]` : s}`));
}

export const serverText = (servers: string[]): string =>
	servers.map((s) => s.replace(/^udp:\/\//, '').replace(/^\[([^\]]+)\]$/, '$1')).join(',');

/** Обычный DNS `fircd` спрашивает только по адресу: имя узнавать ему не у кого. */
export const namedServer = (text = ''): string | undefined =>
	text
		.split(',')
		.map((s) => s.trim())
		.find((s) => s && !s.includes('://') && !isIPv6Entry(s) && !s.startsWith('[') && !isIPv4(s.replace(/:\d+$/, '')));
