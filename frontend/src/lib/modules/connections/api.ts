// Запросы модуля connections и их формы (rust/crates/awgm-mod-connections/BEHAVIOR.md, «Ручки»).
import { ApiError, apiFor } from '$lib/api/core';
import type { L10n } from '$lib/api/coreModules';
import { hostPort } from './view';

const api = apiFor('connections');

export type RouteKind = 'tunnel' | 'direct' | 'iface' | 'local';

export interface Route {
	key: string;
	kind: RouteKind;
	name: string;
	iface?: string;
	count: number;
	bytesIn: number;
	bytesOut: number;
}

export type Missing = 'routes' | 'clients' | 'rules' | 'groups' | 'peers' | 'sites';

export interface Summary {
	id: string;
	/** Секунды Unix по часам роутера. */
	at: number;
	total: number;
	truncated: boolean;
	bytesIn: number;
	bytesOut: number;
	protocols: { tcp: number; udp: number; icmp: number };
	states: string[];
	routes: Route[];
	missing: Missing[];
}

export interface Row {
	proto: string;
	src: string;
	srcPort: number;
	dst: string;
	dstPort: number;
	state?: string;
	ttl?: number;
	/** Адрес назначения — внешний: о нём есть кого спросить, и его есть смысл направлять. */
	public?: boolean;
	/** К открывшему соединение; `bytesOut` — от него. */
	bytesIn: number;
	bytesOut: number;
	packets: number;
	route: string;
	client?: { name: string; mac?: string };
	host?: string;
	rules?: { group: string; host: string }[];
	engineGroup?: string;
	/** Правило Shoes, названное так же, как на его странице. */
	engineRule?: string | L10n;
	/** Куда Shoes отправил соединение; `groups` — через что выбран выход, ближнее — первым. */
	engineExit?: { name: string | L10n; groups?: string[] };
	/** Соединение идёт через Shoes: с этого адреса оно вошло в движок, `адрес:порт`. */
	shoesSrc?: string;
}

export interface Group {
	key: string;
	name: string;
	/** Адрес, когда в `name` не он. */
	sub?: string;
	count: number;
	bytesIn: number;
	bytesOut: number;
}

/** Отбор снимка; пустая строка — не отбирать. */
export interface Filter {
	route: string;
	proto: string;
	state: string;
	q: string;
	client: string;
	dst: string;
}

export const NO_FILTER: Filter = { route: '', proto: '', state: '', q: '', client: '', dst: '' };

function query(params: object): string {
	const out = new URLSearchParams();
	for (const [name, value] of Object.entries(params)) if (value !== '') out.set(name, String(value));
	return out.toString();
}

const path = (id: string) => `/snapshot/${encodeURIComponent(id)}`;

export const takeSnapshot = () => api.post<Summary>('/snapshot');
export const releaseSnapshot = (id: string) => api.del<void>(path(id));
export const getRows = (id: string, params: object) =>
	api.get<{ total: number; offset: number; rows: Row[] }>(`${path(id)}/rows?${query(params)}`);
export const getGroups = (id: string, params: object) =>
	api.get<{ total: number; groups: Group[] }>(`${path(id)}/groups?${query(params)}`);
export const killConnection = ({ proto, src, srcPort, dst, dstPort }: Row) =>
	api.post<void>('/kill', { proto, src, srcPort, dst, dstPort });

/** Поток в движке Shoes: пока он жив, программа продолжает в него по прежнему правилу. Потока нет — не отказ. */
export const closeInShoes = (r: Row) =>
	apiFor('shoes').post<void>('/connections/close', { proto: r.proto, src: r.shoesSrc, dst: hostPort(r.dst, r.dstPort) });

/** Что известно о внешнем адресе; `country` — двухбуквенный код. */
export interface Whois {
	name?: string;
	owner?: string;
	country?: string;
	net?: string;
}
export const whois = (ip: string) => api.get<Whois>(`/whois?${query({ ip })}`);

/** Снимка, о котором спрашивают, у модуля больше нет. */
export const snapshotGone = (e: unknown) => e instanceof ApiError && e.code === 'connections.snapshot_gone';
