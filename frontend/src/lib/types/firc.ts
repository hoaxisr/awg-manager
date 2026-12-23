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
export type FircPkgState = 'absent' | 'legacy' | 'ready' | 'unsupported';

/** Ход операции с пакетом: установка, обновление, удаление. */
export interface FircOpStatus {
	busy: boolean;
	busyAction: string;
	progress: number;
	error?: string;
	/** Код отказа, у которого есть перевод (packageErrorText). */
	errorCode?: string;
}

/** Снятая при переезде сущность; why — код причины из конвертации. */
export interface FircDropped {
	name: string;
	why: string;
}

/** Что переезд переносит и что теряет. Пустые списки бэкенд отдаёт как null. */
export interface FircMigrationReport {
	droppedTunnels: FircDropped[] | null;
	droppedSources: FircDropped[] | null;
	droppedGroups: FircDropped[] | null;
	droppedLists: FircDropped[] | null;
	droppedUplinks: FircDropped[] | null;
	lostGroupChecks: string[] | null;
	lostFilterExclude: string[] | null;
	lostFilters: string[] | null;
	lostProxyGroups: string[] | null;
	linkAdded: string[] | null;
	serversNotFound: string[] | null;
	lostGlobal: boolean;
	lostRouterTraffic: boolean;
	groupsUsingDroppedTunnels: FircDropped[] | null;
	listsConverted: number;
	vlessServerToDirect: boolean;
}

export type FircMigrationPhase = 'plan' | 'fetch' | 'copy' | 'cutover' | 'install' | 'verify' | 'done';

/** Переезд с прежнего рантайма. Конец — phase === 'done', а не наличие report. */
export interface FircMigrationStatus {
	phase: FircMigrationPhase;
	running: boolean;
	error?: string;
	attempts: number;
	nextAttempt?: string;
	stamp?: string;
	copyPath?: string;
	/** Каталог копий: туда ляжет копия, пока её ещё нет. */
	copiesDir: string;
	copyDeleted: boolean;
	/** Legacy по одним файлам: переезд ждёт «Перенести настройки». */
	awaitingStart?: boolean;
	/** Штампы всех копий в каталоге копий, по времени. */
	copies?: string[] | null;
	version?: string;
	report?: FircMigrationReport | null;
	dismissed: boolean;
}

/** GET /api/firc/status. */
export interface FircStatus {
	state: FircPkgState;
	version?: string;
	minVersion: string;
	reason?: string;
	/** legacy только по файлам: прежнего рантайма нет, запускать нечего. */
	noRuntime?: boolean;
	selected: boolean;
	running: boolean;
	conflict?: boolean;
	webUi: { enabled: boolean; port?: number };
	op: FircOpStatus;
	migration?: FircMigrationStatus | null;
	/** Версия в репозитории по последней проверке («Проверить»); нет — не проверяли. */
	latestVersion?: string;
	updateAvailable?: boolean;
	checkError?: string;
}

/**
 * Переезд не закончен: стоит прежний рантайм, либо журнал за точкой невозврата
 * (пакета ещё нет). Журнал с фазой до cutover вне legacy — не переезд: firc
 * поставили руками, бэкенд такой журнал сбрасывает.
 */
export function fircMigrating(st: FircStatus | null): boolean {
	if (!st) return false;
	const phase = st.migration?.phase;
	return st.state === 'legacy' || phase === 'cutover' || phase === 'install' || phase === 'verify';
}

export type FircControlAction = 'start' | 'stop' | 'restart' | 'keep-firc' | 'keep-singbox';
export type FircMigrationAction = 'start' | 'retry' | 'dismiss' | 'delete-copy';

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
