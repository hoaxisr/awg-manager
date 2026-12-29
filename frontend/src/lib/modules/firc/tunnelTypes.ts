// Прокси FIRC (swagger, types.Tunnel*): только то, что читают страницы. Правка пишет прочитанный объект целиком, поэтому
// незнакомые поля не теряются.
import type { MemoryRow } from './desyncTypes';
import type { Tunnel, TunnelState } from './groupTypes';

export interface TunnelSource {
	id?: string;
	kind: 'link' | 'subscription';
	link?: string;
	/** Только у подписки: латиница, цифры, пробел и `._-`. */
	name?: string;
	/** Секрет: на экран попадает только `hostOf`. */
	url?: string;
	/** Секунды между загрузками; 0 — только вручную. */
	interval?: number;
	/** Через что качать; пусто — как сам туннель. */
	fetchVia?: string;
	/** Поверх штатных; пустое значение убирает штатный. */
	headers?: Record<string, string>;
}

export interface TunnelBandwidth {
	url: string;
	strategy?: 'throughput' | 'qualify';
	minMbps?: number;
	speedTolerance?: number;
	sampleMiB?: number;
	budgetMiB?: number;
	interval?: number;
	selectedInterval?: number;
	timeout?: number;
	confirmations?: number;
	adaptive?: boolean;
}

export interface TunnelAdvanced {
	ca?: string;
	fingerprint?: '' | 'chrome' | 'firefox';
	insecure?: boolean;
	kernelTcp?: boolean;
	timeout?: number;
}

export interface TunnelInbound {
	listen: string;
	port: number;
	/** Ключ узла или `*` — вся группа. */
	node: string;
	user?: string;
	/** Секрет: только в поле ввода. */
	password?: string;
}

export interface TunnelConfig extends Tunnel {
	enable: boolean;
	sources?: TunnelSource[];
	/** Только у обхода без сервера: туннель FIRC или `iface:<имя>`. */
	desyncFallback?: string;
	uplink?: { kind: 'auto' | 'iface' | 'tunnel'; ref?: string };
	select?: 'order' | 'latency';
	active?: number;
	by?: 'connection' | 'site' | 'site-client';
	exclude?: string[];
	order?: string[];
	filter?: string;
	filterNot?: string;
	interval?: number;
	silence?: number;
	tolerance?: number;
	failback?: boolean;
	interrupt?: 'off' | 'dead' | 'degraded' | 'all';
	idleTimeout?: number;
	selectedCheckInterval?: number;
	checkUrls?: string[];
	checkStatus?: string;
	bandwidth?: TunnelBandwidth;
	inbounds?: TunnelInbound[];
	/** Только у `opkgtun<N>`. */
	routerPolicies?: boolean;
	advanced?: TunnelAdvanced;
}

export interface NodeCheck {
	ok?: boolean;
	handshakeMs?: number | null;
	firstByteMs?: number | null;
	/** Для порядка, а не для возраста. */
	at?: number;
	why?: string;
	code?: string;
	arg?: string;
}

export interface TunnelNode {
	key: string;
	name: string;
	state: 'active' | 'down' | 'reserve' | 'excluded' | 'skipped';
	check?: NodeCheck | null;
	speed?: { mbps: number };
	/** Только `down`: с какого времени, секунды. */
	since?: number;
	skipReason?: string;
}

export interface SubState {
	name: string;
	error?: string;
	fetching?: boolean;
	/** 0 — ещё ни разу. */
	lastOk?: number;
	nodes?: number;
	usage?: { used: number; total: number; expire: number } | null;
}

export interface TunnelLive extends Omit<TunnelState, 'nodes'> {
	status: 'off' | 'starting' | 'up' | 'no_node' | 'backoff' | 'bad_config' | 'waiting' | 'uplink_down' | 'router';
	nodes?: TunnelNode[];
	subscriptions?: SubState[];
	/** Только у обхода: для скольких имён способ найден. */
	desyncKeys?: number;
	/** `up` — запасной путь сейчас несёт соединения. */
	fallback?: { target: string; up: boolean };
	router?: { state: string; error?: string };
	inbounds?: { port: number; state: string; why?: string }[];
	/** Почему TCP групп не идёт через ядро. */
	tcpOff?: '' | 'acl' | 'kernel' | 'refused';
}

/** Строка предпросмотра: узлы черновика из уже загруженных подписок. */
export interface PreviewRow {
	key: string;
	name: string;
	source?: string;
	excluded?: boolean;
	skipReason?: string;
	/** Сверх 256 узлов: в туннель не попал. */
	overCap?: boolean;
	/** Последний замер iperf3, по запросу пользователя. */
	speed?: { down: number | null; up: number | null; downWhy?: string; upWhy?: string };
}

export interface TunnelPreview {
	matched: number;
	total: number;
	nodes: PreviewRow[];
	subscriptions?: { name: string; cached: boolean }[];
}

export interface ProbeRow extends NodeCheck {
	key: string;
}

export interface SpeedState {
	iperf3: boolean;
	running?: { tunnel: string; key: string; phase: 'preparing' | 'download' | 'upload' | 'finishing' } | null;
}

/** Строка памяти обхода, как её читает карточка списка. */
export type DesyncRow = Pick<MemoryRow, 'key' | 'wins' | 'closed'> & Partial<Pick<MemoryRow, 'proto' | 'at'>>;
