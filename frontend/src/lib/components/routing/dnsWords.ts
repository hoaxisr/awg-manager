// Слова о серверах DNS: способы и что не так с введённым адресом.
import { m } from '$lib/i18n';
import type { DnsWay, ServerProblem } from './dnsServers';

export const WAYS: Record<DnsWay, () => string> = {
	https: m.dns_way_doh,
	tls: m.dns_way_dot,
	h3: m.dns_way_doh3,
	udp: m.dns_way_udp,
	tcp: m.dns_way_tcp,
};

export const SERVER_PROBLEMS: Record<ServerProblem, () => string> = {
	way: m.dns_bad_way,
	address: m.dns_bad_address,
	ipv6: m.dns_bad_ipv6,
};
