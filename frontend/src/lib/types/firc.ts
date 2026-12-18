export type FircRuleType = 'namespace' | 'wildcard' | 'domain' | 'regex' | 'subnet' | 'subnet6';

export interface FircRule {
	id: string;
	name?: string;
	type: FircRuleType | string;
	rule: string;
	enable: boolean;
	proto?: 'tcp' | 'udp';
	ports?: string;
	comment?: string;
	autolist?: string;
	autolistByDomain?: boolean;
}

export interface FircSyncState {
	state: 'idle' | 'queued' | 'fetching' | 'error';
	error: string;
	lastCheck: number;
}

export interface FircGroupList {
	url: string;
	interval?: number;
	lastUpdate?: number;
	rulesTotal?: number;
	rules?: number;
	sync?: FircSyncState;
}

export interface FircGroupResolve {
	/** У группы «только DNS» отсутствует. */
	tunnel?: boolean;
	/** Адреса и DoH-URL через запятую. */
	server: string;
	/** При отказе серверов отвечает общий апстрим; выключается только у группы «только DNS». */
	fallback?: boolean;
}

export interface FircGroupResolverHealth {
	window: number;
	total: number;
	fallbacks: number;
	last: number;
	reason: string;
	resting: boolean;
	since: number;
}

export interface FircGroupResolver {
	source: 'group' | 'firmware' | 'none' | 'off';
	servers: string[];
	health?: FircGroupResolverHealth;
}

export interface FircDeviceSelector {
	allow: string[];
	deny: string[];
}

export type FircBlockAnswer = 'null' | 'nxdomain' | 'refused';

export interface FircGroupCheck {
	mode: 'none' | 'url' | 'keendns';
	url?: string;
	intervalSec?: number;
	timeoutMs?: number;
	failThreshold?: number;
	recoverThreshold?: number;
}

export interface FircGroup {
	id: string;
	name: string;
	interface: string | string[];
	enable: boolean;
	color?: string;
	devices?: FircDeviceSelector;
	list?: FircGroupList | null;
	rules: FircRule[];
	resolve?: FircGroupResolve;
	check?: FircGroupCheck;
	resolver?: FircGroupResolver;
	block?: FircBlockAnswer;
	cloudflare?: boolean;
	/** Прокси-группа, через которую выбран выход. Только в панели: демону поле не уходит. */
	proxyGroupId?: string;
}

/** Состояние пакета firc на роутере (спека фазы 3, п. 6.1). */
export type FircPkgState = 'absent' | 'ready' | 'unsupported';

/** Ход операции с пакетом: установка, обновление, удаление. */
export interface FircOpStatus {
 keepChoiceId?: string;
 pending?: boolean;
 stage?: string;
 download?: { reason: string; retained?: string; downloaded: number; total: number; retryable: boolean; retryAfterSeconds?: number; httpStatus?: number };
	busy: boolean;
	busyAction: string;
	progress: number;
	error?: string;
}

/** GET /api/firc/status. */
export interface FircStatus {
	state: FircPkgState;
	version?: string;
	minVersion: string;
	reason?: string;
	selected: boolean;
	running: boolean;
	conflict?: boolean;
	webUi: { enabled: boolean; port?: number };
	op: FircOpStatus;
	/** Версия в репозитории по последней проверке («Проверить»); нет — не проверяли. */
	latestVersion?: string;
	updateAvailable?: boolean;
	checkError?: string;
}

export type FircControlAction = 'start' | 'stop' | 'restart' | 'keep-firc' | 'keep-singbox';

const WEB_HOST_NAME = /^([A-Za-z0-9-]+\.)*[A-Za-z][A-Za-z0-9-]*$/;
const WEB_HOST_V4 = /^\d{1,3}(\.\d{1,3}){3}$/;
const WEB_HOST_V6 = /^[0-9A-Fa-f:]*:[0-9A-Fa-f:.]*$/;

/**
 * Адрес веб-интерфейса firc на роутере; null — порт неизвестен, адрес страницы
 * не похож на адрес, либо она открыта по https (KeenDNS): порт роутера оттуда не виден.
 */
export function fircWebUiUrl(port: number | undefined, page: { protocol: string; hostname: string }): string | null {
	if (!port || page.protocol !== 'http:') return null;
	const host = page.hostname.replace(/^\[(.*)\]$/, '$1');
	const v6 = WEB_HOST_V6.test(host);
	if (!v6 && !WEB_HOST_V4.test(host) && !WEB_HOST_NAME.test(host)) return null;
	return `http://${v6 ? `[${host}]` : host}:${port}/`;
}

/** Запись туннеля firc как пришла: известные поля + всё остальное без изменений. */
export type FircRouteTunnel = { id: string; device: string; description: string; enable: boolean } & Record<string, unknown>;

export type FircRouteStatus = 'off' | 'starting' | 'up' | 'no_node' | 'backoff' | 'bad_config' | 'waiting' | 'uplink_down' | 'router';

export interface FircRouteState {
	id: string;
	status: FircRouteStatus;
	since: number;
	active: string[];
	nodes: { key?: string; name?: string }[];
	rxBps: number;
	txBps: number;
	router?: { name: string; state: 'pending' | 'ready' | 'failed' | 'foreign' };
}
