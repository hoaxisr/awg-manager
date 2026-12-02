export function stripFircEmojis(text: string | undefined | null): string {
	if (!text) return '';
	const cleaned = text
		.replace(
			/[\u{1F1E6}-\u{1F1FF}\u{1F300}-\u{1FAFF}\u{2600}-\u{27BF}\u{FE00}-\u{FE0F}\u{200D}]+/gu,
			'',
		)
		.replace(/\s{2,}/g, ' ')
		.trim();
	return cleaned || text;
}

export interface FircTunnelUplink {
	kind: 'auto' | 'iface' | 'tunnel';
	ref: string;
}

export interface FircTunnelSource {
	id: string;
	kind: 'link' | 'subscription';
	link?: string;
	name?: string;
	url?: string;
	interval?: number;
	headers?: Record<string, string>;
}

export interface FircTunnelAdvanced {
	ca: string;
	insecure: boolean;
	timeout: number;
	kernelTcp: boolean;
	fingerprint: '' | 'chrome' | 'firefox';
}

export interface FircTunnelInbound {
	port: number;
	listen: string;
	node: string;
	user: string;
	password: string;
}

export interface FircTunnelInboundState {
	port: number;
	state: 'up' | 'busy' | 'no-node' | 'no-address' | 'not-lan' | 'starting' | 'off';
	why: string;
	rxBps: number;
	txBps: number;
}

export interface FircTunnel {
	id: string;
	device: string;
	description: string;
	enable: boolean;
	active: number;
	by: 'connection' | 'site' | 'site-client';
	interval: number;
	silence: number;
	filter: string;
	filterExclude?: string;
	order: string[];
	exclude: string[];
	sources: FircTunnelSource[];
	uplink: FircTunnelUplink;
	advanced: FircTunnelAdvanced;
	inbounds: FircTunnelInbound[];
	// Legacy compatibility fields
	name?: string;
	type?: string;
	url?: string;
	ip?: string;
	state?: string;
	current?: string;
}

export type FircTunnelStatus =
	| 'off'
	| 'starting'
	| 'up'
	| 'no_node'
	| 'backoff'
	| 'bad_config'
	| 'waiting'
	| 'uplink_down'
	| 'router';

export interface FircTunnelNodeState {
	key: string;
	name: string;
	source: string;
	state: 'active' | 'down' | 'reserve' | 'excluded' | 'missing' | 'skipped';
	since: number;
	skipReason?: string;
	v6?: boolean;
}

export interface FircTunnelSubUsage {
	used: number;
	total: number;
	expire: number;
}

export interface FircTunnelSubState {
	name: string;
	nodes: number;
	fetching: boolean;
	lastOk: number;
	lastTry: number;
	error: string;
	usage?: FircTunnelSubUsage | null;
}

export interface FircTunnelFilteredNode {
	key: string;
	name: string;
	source: string;
}

export interface FircTunnelState {
	id: string;
	device: string;
	status: FircTunnelStatus;
	why?: string;
	since: number;
	backoffS: number;
	lastExit: number;
	uplinkOk: boolean;
	tcpPort: number;
	tcpSkipped: string[];
	tcpOff: '' | 'acl' | 'kernel' | 'refused';
	active: string[];
	groups: string[];
	nodes: FircTunnelNodeState[];
	filteredNodes?: FircTunnelFilteredNode[];
	subscriptions: FircTunnelSubState[];
	rxBps: number;
	txBps: number;
	inbounds: FircTunnelInboundState[];
}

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

export interface FircInterfaceOption {
	id: string;
	name?: string;
	ndmsName?: string;
	role?: 'tunnel' | 'wan' | 'lan' | 'other';
	up?: boolean;
	awgmSingboxProxy?: boolean;
}

export interface FircRecoveryMarker {
	reason?: string;
	transitionId?: string;
	targetEngine?: string;
	previousEngine?: string;
	failedStep?: string;
	lastCompleted?: string;
	timestamp?: number;
}

export interface FircStatus {
	fircdInstalled: boolean;
	tunvlessInstalled: boolean;
	running: boolean;
	selected: boolean;
	version?: string;
	socketPath: string;
	dnsProxyEndpoint: string;
	inboundPort: number;
	dnsPort?: number;
	tunnelsCount: number;
	groupsCount: number;
	lastError?: string;
	recoveryRequired?: boolean;
	recoveryReason?: string;
	recoveryMarker?: FircRecoveryMarker | null;
	/** Восстановление отложено из-за стороннего firc до перезапуска AWG Manager. */
	restartRequired?: boolean;
	/** На роутере сторонний firc; остальные поля при нём не заполнены. */
	foreign?: FircForeign;
}

/** Сторонний firc: панель им не управляет, только сообщает, что он есть. */
export interface FircForeign {
	package?: string;
	binary?: string;
	/** Веб-интерфейс firc, если порт задан в его конфиге явно. */
	webPort?: number;
	/** Пусто — firc слушает все адреса. */
	webHost?: string;
}

const FOREIGN_HOST_NAME = /^([A-Za-z0-9-]+\.)*[A-Za-z][A-Za-z0-9-]*$/;
const FOREIGN_HOST_V4 = /^\d{1,3}(\.\d{1,3}){3}$/;
const FOREIGN_HOST_V6 = /^[0-9A-Fa-f:]*:[0-9A-Fa-f:.]*$/;

/**
 * Адрес интерфейса стороннего firc; null — порт неизвестен, адрес не похож на
 * адрес, либо страница открыта по https (KeenDNS): порт роутера оттуда не виден.
 */
export function fircForeignWebUrl(foreign: FircForeign, page: { protocol: string; hostname: string }): string | null {
	if (!foreign.webPort || page.protocol !== 'http:') return null;
	const host = (foreign.webHost || page.hostname).replace(/^\[(.*)\]$/, '$1');
	const v6 = FOREIGN_HOST_V6.test(host);
	if (!v6 && !FOREIGN_HOST_V4.test(host) && !FOREIGN_HOST_NAME.test(host)) return null;
	return `http://${v6 ? `[${host}]` : host}:${foreign.webPort}/`;
}

export type FircInstallState =
	| 'not_installed'
	| 'installed'
	| 'running'
	| 'recovery_required'
	| 'installing'
	| 'uninstalling'
	| 'unavailable'
	| 'foreign';

export interface FircInstallStatus {
	state: FircInstallState;
	installedVersion?: string;
	availableVersion?: string;
	updateAvailable?: boolean;
	available: boolean;
	unavailableReason?: string;
	activeEngine: boolean;
	foreign?: FircForeign;
	/** Куда отложена конфигурация снятого стороннего firc. */
	foreignConfigDir?: string;
	dependentServices?: string[];
	ndmHookPresent: boolean;
	fircdPresent: boolean;
	tunvlessPresent: boolean;
	initScriptPresent: boolean;
	configPresent: boolean;
	freeDiskBytes?: number;
	requiredDiskBytes?: number;
	busy: boolean;
	busyAction?: string;
	progress?: number;
	error?: string;
}

export interface FircEnginePurgeResult {
	engine: 'sing-box' | 'firc' | string;
	tunnelsRemoved: number;
	groupsRemoved: number;
	subscriptionsRemoved?: number;
	runtimeRemoved: boolean;
	snapshotCreated?: FircSnapshotMeta;
	preservedSnapshots: number;
}

export interface FircSnapshotMeta {
	id: string;
	createdAt: number;
	label: string;
	trigger: 'auto-pre-migrate' | 'auto-pre-reverse' | 'auto-pre-purge' | 'manual' | string;
	activeEngine: string;
	fircTunnelsCount: number;
	fircGroupsCount: number;
	filesCount: number;
	postActionError?: string;
	recoveryRequired?: boolean;
}

export interface FircMigrationOverview {
	activeEngine: string;
	fircRunning: boolean;
	fircInstalled?: boolean;
	singboxRunning: boolean;
	singboxInstalled?: boolean;
	singboxTunnelsCount?: number;
	singboxSubscriptionsCount?: number;
	fircTunnelsCount?: number;
	fircGroupsCount?: number;
	snapshots: FircSnapshotMeta[];
}

export interface FircProxyGroup {
	id: string;
	name: string;
	interfaces: string[];
	check?: FircGroupCheck;
}

export interface FircInboundServerItem {
	id: string;
	name: string;
	category: 'awgm' | 'system';
	running: boolean;
	detail: string;
}

export interface FircServerRoutingConfig {
	enabledServers: string[];
	awgServer?: boolean;
	wdttServer?: boolean;
	freeTurnServer?: boolean;
	vlessXhttpServer?: boolean;
}

export interface FircExtConfig {
	globalTarget?: string;
	proxyGroups: FircProxyGroup[];
	serverRouting: FircServerRoutingConfig;
	availableServers?: FircInboundServerItem[];
	/** Подсети, вписанные в devices.allow самим awg-manager (только в ответе). */
	managedSubnets?: string[];
	/** Группа → прокси-группа, чью проверку она наследует; меняется сохранением групп. */
	groupLinks?: Record<string, string> | null;
}

export interface FircAutolistAddressGroup {
	id: string;
	name: string;
}

export interface FircAutolistAddress {
	address: string;
	outcome: string;
	how: string;
	group: string;
	proto: string;
	port: number;
	name: string;
	ptr: string;
	ptrState: string;
	why: string;
	fails: number;
	clients: string[];
	firstAt: number;
	lastAt: number;
	groups: FircAutolistAddressGroup[];
}

export interface FircAutolistCandidate {
	domain: string;
	host: string;
	why: string;
	fails: number;
	clients: string[];
	lastAt: number;
	state: string;
	notes: string;
}

export interface FircAutolistProbeResult {
	host: string;
	at: number;
	verdict: string;
	why: string;
	bytes?: number;
	error?: string;
	candidate?: string;
	resolver?: string;
	address?: string;
	httpStatus?: number;
}

export interface FircAutolistProbes {
	usedHour: number;
	queued: number;
	running: boolean | string | null;
	results: FircAutolistProbeResult[];
}

export interface FircAutolistStatus {
	enabled: boolean;
	running?: boolean;
	failures?: number;
	listed: number;
	whyOff?: string;
	checking?: boolean;
	checkedAt?: number;
	switchedOff?: number;
	switchedOn?: number;
	mode: string;
	group?: string;
	groupId?: string;
	groupName?: string;
	interface?: string;
	failuresDay: number;
	ambiguousDay?: number;
	wanWarning?: boolean;
	addedHour?: number;
	addresses: FircAutolistAddress[];
	candidates: FircAutolistCandidate[];
	probes?: FircAutolistProbes;
}

