// Серверы DNS: известные показаны галками, остальные — строками. В модели и те и другие — адреса в `dnsServers`.
import { isIPv4 } from '$lib/utils/cidr';
import { isIPv6Entry } from '$lib/utils/ipFamily';
import { hostName } from '$lib/utils/hostName';

/** Чем спрашивать сервер — начало его адреса. */
export type DnsWay = 'https' | 'tls' | 'h3' | 'udp' | 'tcp';
/** Чем спрашивают известные серверы: одним на всех. */
export type KnownWay = 'https' | 'tls';

export const DNS_WAYS: readonly DnsWay[] = ['https', 'tls', 'h3', 'udp', 'tcp'];

/** Известные серверы; сертификаты у них — и на адрес IP: имя узнавать не нужно. */
export const KNOWN = {
	cloudflare: '1.1.1.1',
	google: '8.8.8.8',
	quad9: '9.9.9.9',
	adguard: '94.140.14.14',
	yandex: '77.88.8.8',
};

const DOH_PATH = '/dns-query';
const knownServer = (way: KnownWay, ip: string) => (way === 'https' ? `https://${ip}${DOH_PATH}` : `tls://${ip}`);
const isKnown = (way: KnownWay, server: string) => Object.values(KNOWN).some((ip) => knownServer(way, ip) === server);

/** Чем спрашивают известные — по первому из них; `null` — таких в списке нет. */
export function wayOf(servers: string[]): KnownWay | null {
	const ways = ['https', 'tls'] as const;
	for (const server of servers) {
		const way = ways.find((w) => isKnown(w, server));
		if (way) return way;
	}
	return null;
}

export function hasKnown(servers: string[], way: KnownWay, ip: string): boolean {
	return servers.includes(knownServer(way, ip));
}

export function setKnown(servers: string[], way: KnownWay, ip: string, on: boolean): string[] {
	const server = knownServer(way, ip);
	const others = servers.filter((s) => s !== server);
	return on ? [...others, server] : others;
}

/** Известные — тем же порядком, но другим способом. Свои не меняются; ставший известным второй раз не нужен. */
export function setWay(servers: string[], way: KnownWay): string[] {
	const from = way === 'https' ? 'tls' : 'https';
	const changed = servers.map((s) => {
		const ip = Object.values(KNOWN).find((x) => knownServer(from, x) === s);
		return ip === undefined ? s : knownServer(way, ip);
	});
	return changed.filter((s, i) => !isKnown(way, s) || changed.indexOf(s) === i);
}

/** Не показанные галками, с местом в списке. Известный, записанный другим способом, — тоже здесь. */
export function ownServers(servers: string[]): { index: number; server: string }[] {
	const way = wayOf(servers);
	return servers.map((server, index) => ({ index, server })).filter((x) => way === null || !isKnown(way, x.server));
}

/** Способ и адрес, каким его вводят: без начала и обычного пути DoH. */
export function shownServer(server: string): { way: DnsWay; address: string } {
	const [, way, rest] = /^(\w+):\/\/(.*)$/.exec(server) ?? [];
	const known = DNS_WAYS.find((w) => w === way);
	// Такого модуль не хранит; показать всё же надо как есть.
	if (!known) return { way: 'udp', address: server };
	const [host, path] = /^([^/]*)(.*)$/.exec(rest)!.slice(1);
	const address = path === DOH_PATH && overHttp(known) ? host : rest;
	return { way: known, address: address.replace(/^\[([^\]]+)\]$/, '$1') };
}

/** Такие ответы провайдер может подменить (BEHAVIOR.md, B67). */
export const isPlain = (way: DnsWay) => way === 'udp' || way === 'tcp';
const overHttp = (way: DnsWay) => way === 'https' || way === 'h3';

export type ServerProblem = 'way' | 'address' | 'ipv6';

export interface TypedServer {
	/** Из адреса, если он введён целиком. */
	way: DnsWay;
	/** `null` — с таким адресом модуль откажет или движок не ответит. */
	server: string | null;
	problem?: ServerProblem;
	/** Адрес — имя: его ещё надо узнать. */
	named: boolean;
}

/** Введённое в окне: адрес, имя, с портом и без, или весь адрес с началом. `ways` — чем умеет спрашивать движок. */
export function readServer(chosen: DnsWay, text: string, ways: readonly DnsWay[] = DNS_WAYS): TypedServer {
	const [, scheme, rest] = /^(?:([a-z][a-z0-9+.-]*):\/\/)?(.*)$/is.exec(text.trim())!;
	const way = ways.find((w) => w === (scheme === undefined ? chosen : scheme.toLowerCase()));
	const no = (problem: ServerProblem): TypedServer => ({ way: way ?? chosen, server: null, problem, named: false });
	if (!way) return no('way');
	const [, authority, tail] = /^([^/?#]*)(.*)$/s.exec(rest)!;
	// Пробелов и кавычек модуль не принимает; путь есть только у DoH.
	if (/[\s"\p{Cc}]/u.test(rest) || (tail.startsWith('/') && !overHttp(way))) return no('address');
	const path = tail === '' && overHttp(way) ? DOH_PATH : tail;

	const [, v6, v6Port = ''] = isIPv6Entry(authority) ? ['', authority] : (/^\[([^\]]+)\](:\d+)?$/.exec(authority) ?? []);
	if (v6 !== undefined) {
		if (!isIPv6Entry(v6) || !isPort(v6Port)) return no('address');
		return isPlain(way) ? { way, server: `${way}://[${v6}]${v6Port}${path}`, named: false } : no('ipv6');
	}
	const [, name = '', port = ''] = /^([^:]*)(:\d+)?$/.exec(authority) ?? [];
	const host = isIPv4(name) ? name : hostName(name.replace(/\.$/, ''));
	if (host === null || !isPort(port)) return no('address');
	return { way, server: `${way}://${host}${port}${path}`, named: !isIPv4(name) };
}

const isPort = (port: string) => port === '' || (Number(port.slice(1)) > 0 && Number(port.slice(1)) <= 65535);
