// Туннели ядра: запросы и типы на проводе — rust/crates/awgm-proto/src/{tunnel,check}.rs,
// тела запросов — awgm-core/src/tunnel/record.rs. Пустое ядро не пишет, такие поля необязательны.
import { coreFetch } from '$lib/api/core';

export type Backend = 'kernel' | 'nativewg';
/** `external` — выключен, но интерфейс поднят не ядром. */
export type TunnelState = 'stopped' | 'starting' | 'running' | 'external' | 'error';
export type WanRef = 'auto' | { iface: string } | { tunnel: string };
export type CheckMethod = 'http' | 'warp' | 'icmp';
/** `paused` — туннель не поднят или у роутера нет интернета; `waiting` — удачи после старта или смены сервера ещё не было. */
export type CheckState = 'off' | 'paused' | 'waiting' | 'ok' | 'failing' | 'down';
/** `skipped_place` и `not_warp` — связь есть, но не та. */
export type CheckCause = 'no_link' | 'skipped_place' | 'not_warp';

export interface CheckSettings {
	enabled: boolean;
	method: CheckMethod;
	/** `http` — URL, `icmp` — IPv4 или имя узла; пусто — общий адрес. */
	target: string;
	intervalSec: number;
	/** Неудач подряд до `down`. */
	failThreshold: number;
	/** Предел задержки, мс: серия ответов медленнее — `slow`. Нет — выключен. */
	maxLatencyMs?: number;
	excludeColos: string[];
	/** Убирать из политик доступа, пока нет связи. Выключенное ядро не пишет. */
	hold?: boolean;
}

export interface CheckProbe {
	at: number;
	ok: boolean;
	latencyMs?: number;
	colo?: string;
	loc?: string;
	cause?: CheckCause;
	error?: string;
}

export interface TunnelCheck {
	settings: CheckSettings;
	state: CheckState;
	fails: number;
	/** Отвечает медленнее `maxLatencyMs`; туннель при этом работает. */
	slow?: boolean;
	/** Первая неудача серии, секунды Unix. */
	failingSince?: number;
	/** Адрес, по которому проверка идёт на деле. */
	target: string;
	last?: CheckProbe;
	/** Описания политик доступа, из которых туннель убран до восстановления связи; нет таких — ключа нет. */
	holds?: string[];
}

/** Запись журнала проверок: проба или пауза. */
export interface CheckEntry extends CheckProbe {
	/** Номер один на весь журнал; начало — своё у каждого запуска ядра. */
	n: number;
	id: string;
	/** 0 — пробы не было: туннель опустили. */
	threshold: number;
	transition?: 'failed' | 'recovered' | 'paused' | 'resumed';
	/** Первая проба нового сервера. */
	serverChanged?: boolean;
}

/** Событие потока `pingcheck`. */
export interface CheckEvent {
	entry: CheckEntry;
	check: TunnelCheck;
}

export interface AwgParams {
	qlen: number;
	jc: number;
	jmin: number;
	jmax: number;
	s1: number;
	s2: number;
	s3: number;
	s4: number;
	h1: string;
	h2: string;
	h3: string;
	h4: string;
	i1?: string;
	i2?: string;
	i3?: string;
	i4?: string;
	i5?: string;
	headerProtectionKey?: string;
	contentPaddingAddition?: string;
	rekeyAfterTime?: string;
	rekeyTimeout?: string;
	rejectAfterTime?: string;
	keepaliveTimeout?: string;
	maxHandshakeAttempts?: string;
	randomTrailers?: boolean;
	disableCookies?: boolean;
}

/** Без `privateKey`: из ядра он не выходит. */
export interface TunnelInterface {
	addresses: string[];
	mtu: number;
	dns: string[];
	awg: AwgParams;
}

/** Без `presharedKey`. */
export interface TunnelPeer {
	publicKey: string;
	endpoint: string;
	allowedIps: string[];
	persistentKeepalive?: string;
}

export interface Tunnel {
	id: string;
	name: string;
	enabled: boolean;
	backend: Backend;
	defaultRoute: boolean;
	wan: WanRef;
	publicKey?: string;
	/** Задан ли `presharedKey`; самого ключа ядро не отдаёт. */
	hasPresharedKey: boolean;
	interface: TunnelInterface;
	peer: TunnelPeer;
	link: { ndms: string; kernel: string } | null;
	state: TunnelState;
	/** Причина состояния `error`. */
	reason?: string;
	activeWan?: string;
	endpoint?: string;
	/** Секунды Unix. */
	handshake?: number;
	/** С какого времени интерфейс на связи, секунды Unix. */
	upSince?: number;
	rx: number;
	tx: number;
	/** Правка записи ещё не применена. */
	stale: boolean;
	/** MTU, который задали в самом роутере; нет поля — совпадает с `interface.mtu` или неизвестен. */
	routerMtu?: number;
	check: TunnelCheck;
	/** Модуль-создатель. */
	createdBy?: string;
	/** Пир ходит на локальное реле компонента; `peer.endpoint` — сервер за ним. `.conf` такого ядро не отдаёт. */
	relayPort?: number;
}

interface Common {
	name: string;
	defaultRoute: boolean;
	wan: WanRef;
	check: Partial<CheckSettings>;
}

/** `conf` — текст `.conf` вместо `interface` и `peer`. */
export type TunnelCreate = Omit<Common, 'check'> & { enabled?: boolean; backend: Backend; check?: Common['check'] } & (
		| { interface: TunnelInterface & { privateKey: string }; peer: TunnelPeer & { presharedKey?: string }; conf?: never }
		| { conf: string; interface?: never; peer?: never }
	);

/** Нет поля — прежнее значение; блоки `interface` и `peer` заменяются целиком. */
export type TunnelEdit = Partial<Common> &
	(
		| {
				/** Нет `privateKey` — прежний. */
				interface?: TunnelInterface & { privateKey?: string };
				/** Нет `presharedKey` — прежний, `''` — снять. */
				peer?: TunnelPeer & { presharedKey?: string };
				conf?: never;
		  }
		| { conf: string; interface?: never; peer?: never }
	);

export interface KmodStatus {
	loaded: boolean;
	/** Загружен или загрузится с первым туннелем kernel. */
	available: boolean;
	loadedVersion: string | null;
	diskVersion: string | null;
	restartNeeded: boolean;
}

/** Заведённое на прежнем интерфейсе руками: перевод его не перенесёт (`ndms/bound.rs`). */
export interface ConvertBound {
	kind: 'route' | 'dnsRoute' | 'nameServer';
	value: string;
}

/** Что сделает перевод на средства Keenetic (`supervisor/convert.rs`); нельзя — `refusal` и пустые списки. */
export interface ConvertPlan {
	possible: boolean;
	refusal?: string;
	interface?: { ndms: string; kernel: string };
	policies: string[];
	hiddenFromExits: boolean;
	children: { id: string; name: string }[];
	keepalive?: { was: string; becomes: string };
	/** Заведённое на прежнем интерфейсе человеком: перейдёт на новый. */
	moved: ConvertBound[];
}

export interface WanEntry {
	id: string;
	label: string;
	up: boolean;
}

export interface SystemInfo {
	version: string;
	arch: string;
	model: string | null;
	firmware: string | null;
	/** Секунды Unix по часам роутера. */
	time: number;
	/** Смещение пояса в секундах; `null` — NDMS не ответил. */
	offset: number | null;
	startedAt: number;
	backends: { nativewg: boolean; kernel: KmodStatus };
}

/** Предел тела запроса у ядра (`BODY_MAX` в http.rs). */
export const BODY_MAX = 2 * 1024 * 1024;

/** Чей туннель пробуют и меряют: свой ядра или роутера (`routerTunnels.ts`). */
export type TunnelOwner = 'tunnels' | 'router-tunnels';

const one = (id: string, sub = '', owner: TunnelOwner = 'tunnels') => `/api/${owner}/${encodeURIComponent(id)}${sub}`;

export const list = () => coreFetch<Tunnel[]>('/api/tunnels');
export const get = (id: string) => coreFetch<Tunnel>(one(id));
export const create = (body: TunnelCreate) => coreFetch<{ id: string }>('/api/tunnels', { method: 'POST', body });
export const edit = (id: string, body: TunnelEdit) => coreFetch<void>(one(id), { method: 'PUT', body });
export const remove = (id: string) => coreFetch<void>(one(id), { method: 'DELETE' });
export const start = (id: string) => coreFetch<void>(one(id, '/start'), { method: 'POST' });
export const stop = (id: string) => coreFetch<void>(one(id, '/stop'), { method: 'POST' });
export const restart = (id: string) => coreFetch<void>(one(id, '/restart'), { method: 'POST' });
/** Вернуть в роутер сохранённый MTU: его изменили в Keenetic (`routerMtu`). */
export const restoreMtu = (id: string) => coreFetch<void>(one(id, '/restore-mtu'), { method: 'POST' });
export const convertPlan = (id: string) => coreFetch<ConvertPlan>(one(id, '/convert'));
/** Идёт до десятков секунд; новый интерфейс после ответа ещё поднимается. */
export const convert = (id: string) => coreFetch<void>(one(id, '/convert'), { method: 'POST' });
/** Файл `.conf` — с закрытыми ключами. */
export const exportConf = (id: string) => coreFetch<{ conf: string }>(one(id, '/conf'), { method: 'POST' });
export const testConnectivity = (id: string, owner?: TunnelOwner) =>
	coreFetch<{ ok: boolean; latencyMs?: number; reason?: string }>(one(id, '/test/connectivity', owner), { method: 'POST' });
export const checks = () => coreFetch<{ id: string; check: TunnelCheck }[]>('/api/pingcheck');
/** Без id — все; итога не ждёт. */
export const checkNow = (id?: string) => coreFetch<void>('/api/pingcheck/run', { method: 'POST', body: { id } });
/** Без `id` — всех туннелей; `last` — сколько последних у каждого. */
export const getCheckLog = (id?: string, after = 0, last?: number) =>
	coreFetch<{ entries: CheckEntry[]; next: number }>(
		`/api/pingcheck/log?${id === undefined ? '' : `id=${encodeURIComponent(id)}&`}after=${after}${last === undefined ? '' : `&last=${last}`}`,
	);
export const clearCheckLog = (id: string) =>
	coreFetch<void>(`/api/pingcheck/log?id=${encodeURIComponent(id)}`, { method: 'DELETE' });
export const kmod = () => coreFetch<KmodStatus>('/api/kmod');
export const wan = () => coreFetch<WanEntry[]>('/api/wan');
export const system = () => coreFetch<SystemInfo>('/api/system');
