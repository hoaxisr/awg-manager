
// ─────────────────────────────────────────────
// #region System — info, WAN, interfaces
// ─────────────────────────────────────────────

export interface GeoFileEntry {
	type: 'geosite' | 'geoip';
	path: string;
	url: string;
	size: number;
	tagCount: number;
	updated: string;
}

export interface DownloadRoute {
	tag: string;
	kind?: 'direct' | 'awg' | 'iface' | 'singbox' | 'subscription';
}

export interface DownloadOutbound {
	tag: string;
	kind: 'direct' | 'awg' | 'iface' | 'singbox' | 'subscription';
	label: string;
	detail?: string;
	available: boolean;
}

export interface GeoTag {
	name: string;
	count: number;
}

/** Снимок события `system:stats` (internal/sysstats). */
export interface SystemStats {
	cpuPercent?: number;
	memTotalKb: number;
	memAvailableKb: number;
	daemonRssKb: number;
	uptimeSec: number;
	daemonUptimeSec: number;
	model?: string;
	/** Температуры, °C; поля нет, если датчика нет. */
	cpuTempC?: number;
	wifi24TempC?: number;
	wifi5TempC?: number;
	/** История, до 53 значений, старые первыми: CPU в процентах (0 — нет замера), память и RSS в КБ. */
	cpuHistory: number[];
	memUsedHistoryKb: number[];
	rssHistoryKb: number[];
}

export interface SystemInfo {
	version: string;
	goVersion: string;
	goArch: string;
	goOS: string;
	keeneticOS: string;
	isOS5: boolean;
	/** Прошивка умеет интерфейсы OpkgTun (KeeneticOS 5.x) — от них зависят режимы fakeip-tun и policy-tun. */
	supportsOpkgTun?: boolean;
	firmwareVersion: string;
	supportsExtendedASC: boolean;
	supportsHRanges: boolean;
	supportsPingCheck: boolean;
	totalMemoryMB: number;
	isLowMemory: boolean;
	gcMemLimit: string;
	gogc: string;
	disableMemorySaving: boolean;
	kernelModuleExists: boolean;
	kernelModuleLoaded: boolean;
	kernelModuleModel: string;
	kernelModuleVersion: string;
	/** Version reported by the module currently in the kernel, "" if not loaded. */
	kernelModuleLoadedVersion?: string;
	kernelModuleLoadError?: string;
	/** Loaded awg_proxy version (NativeWG); >= 1.4.0 supports AWG 3.1. */
	awgProxyVersion?: string;
	/** awg_proxy version shipped with this build (in /opt/etc/awg-manager/modules). */
	awgProxyExpectedVersion?: string;
	/** Firmware ASC knows AWG 3.x (5.02.A.11+): NativeWG carries all 3.x params itself, no awg_proxy. */
	supportsWireguardASC3?: boolean;
	isAarch64: boolean;
	activeBackend: string;
	routerIP: string;
	routerTime?: string;
	routerTimezone?: string;
	routerTimezoneOffsetMinutes?: number;
	bootInProgress: boolean;
	/** >0 when started with -slow-request-ms (init script); drives Profiling log filter chip */
	slowRequestThresholdMs?: number;
	backendAvailability: { nativewg: boolean; kernel: boolean };
	/** Why NativeWG is unavailable (empty when available): 'no-component' | 'no-obfuscation'. */
	nativewgReason?: string;
	singbox?: {
		installed: boolean;
		version: string;
	};
	routerDetails?: {
		model?: string;
		modelDisplay?: string;
		portedBuild?: boolean;
		hardwareId?: string;
		region?: string;
		architecture?: string;
		cpuModel?: string;
		cpuTempC?: number;
		wifi24TempC?: number;
		wifi5TempC?: number;
		memoryUsedMB?: number;
		memoryTotalMB?: number;
		memoryUsedPercent?: number;
		firmwareTitle?: string;
		firmwareRelease?: string;
		firmwareSandbox?: string;
		firmwareBuildDate?: string;
		bootSlot?: string;
		uptimeHuman?: string;
		loadAverage?: string;
		opkgStorage?: string;
		vpnComponents?: string[];
		storageComponents?: string[];
		featureComponents?: string[];
		meshMembers?: string[];
	};
}

export interface WANInterface {
	name: string;
	label: string;
	state: string;
}

export interface RouterInterface {
	name: string;
	label: string;
	up: boolean;
	/** Используется автосписком, чтобы не предлагать LAN/bridge как tunnel target. */
	securityLevel?: string;
	type?: string;
}

export interface WANStatus {
	interfaces: Record<string, WANInterfaceStatus>;
	anyWANUp: boolean;
}

export interface WANInterfaceStatus {
	up: boolean;
	label: string;
}

export interface TerminalStatus {
	installed: boolean;
	running: boolean;
	sessionActive: boolean;
}

// #endregion

// ─────────────────────────────────────────────
// #region Settings
// ─────────────────────────────────────────────

export interface ServerSettings {
	port: number;
	// Легаси-одиночный интерфейс (downgrade-совместимость); новый код
	// читает interfaces.
	interface: string;
	// kernel-имена интерфейсов, на IPv4 которых слушает HTTP-сервер;
	// пусто = все (0.0.0.0). Живая смена — через /server/listen/change.
	interfaces?: string[];
}

// GET /server/listen — текущее состояние HTTP-листенеров.
export interface ServerListenState {
	port: number;
	interfaces: string[];
	boundAddrs: string[];
	pendingConfirm: boolean;
	confirmDeadline?: string;
}

// POST /server/listen/change — живая смена адреса (confirm-or-revert).
export interface ServerListenChangeResult {
	confirmToken: string;
	confirmDeadline: string;
	boundAddrs: string[];
}

export interface PingCheckDefaults {
	method: 'http' | 'icmp';
	target: string;
	interval: number;
	failThreshold: number;
}

export interface PingCheckSettings {
	enabled: boolean;
	defaults: PingCheckDefaults;
}

export interface LoggingSettings {
	enabled: boolean;
	maxAge: number;
	logLevel: string;
	singboxLogLevel: string;
	appMaxEntries: number;
	singboxMaxEntries: number;
}

export interface UpdateSettings {
	checkEnabled: boolean;
	channel: 'stable' | 'develop';
	autoInstallEnabled: boolean;
	autoInstallIntervalDays: number;
	autoInstallTime: string;
	statsEnabled: boolean;
	/** Не сохранять снимок данных перед установкой обновления; по умолчанию false. */
	snapshotDisabled?: boolean;
}

export interface DownloadSettings {
	routeTag: string;
	routeKind?: 'direct' | 'awg' | 'iface' | 'singbox' | 'subscription';
}

export interface GeoFileSettings {
	autoRefreshEnabled: boolean;
	refreshIntervalHours: number;
	refreshMode?: 'interval' | 'daily';
	refreshDailyTime?: string;
}

/** Частичное значение: вложенные объекты — тоже по полям, массивы — целиком. */
type PatchOf<T> = T extends readonly unknown[] ? T : T extends object ? { [K in keyof T]?: PatchOf<T[K]> } : T;

/**
 * Тело POST /settings/update: только меняемые поля, в том числе внутри блоков —
 * бэкенд накладывает их по полям, опущенное сохраняется (F684). Слать весь
 * снимок настроек нельзя: устаревший снимок другой вкладки откатил бы чужие
 * изменения (например, перевыпущенный apiKey).
 */
export type SettingsPatch = PatchOf<Settings>;

export interface Settings {
	authEnabled: boolean;
	/**
	 * Session idle lifetime in hours (1..720, default 24). Optional —
	 * legacy backends omit it; UI falls back to 24.
	 */
	sessionTtlHours?: number;
	/**
	 * MCP-эндпоинт /mcp включён. По умолчанию выключен; ключи доступа
	 * управляются через /mcp/keys*. Optional — legacy backends omit it.
	 */
	mcpEnabled?: boolean;
	/**
	 * Phobos-релей принудительно процессом (выключатель kernel-релея
	 * awgm_relay). Optional — legacy backends omit it.
	 */
	obfuscatorRelayProcess?: boolean;
	/** Причина, по которой сторож выключил kernel-релей (пусто — не срабатывал). */
	obfuscatorKmodTripped?: string;
	apiKey?: string;
	server: ServerSettings;
	pingCheck: PingCheckSettings;
	logging: LoggingSettings;
	disableMemorySaving: boolean;
	updates: UpdateSettings;
	download: DownloadSettings;
	geoFile: GeoFileSettings;
	connectivityCheckUrl: string;
	monitoringExcludedTunnels?: string[];
	/**
	 * Адрес bootstrap-резолвера sing-box (dns-bootstrap в 00-base.json):
	 * им резолвятся доменные адреса endpoint'ов туннелей и серверов
	 * подписок. Отвечает раньше любого другого DNS, поэтому только IP.
	 * Пусто — адрес в конфиге не навязывается (issue #770).
	 */
	singboxBootstrapDNS?: string;
	/**
	 * Порт experimental.clash_api.external_controller в 00-base.json.
	 * Хост всегда 127.0.0.1: Clash API — служебный канал управления
	 * awg-manager, а не пользовательский слушатель. 0 — порт по
	 * умолчанию (9099), issue #788.
	 */
	singboxClashPort?: number;
}

// #endregion

// ─────────────────────────────────────────────
// #region Auth & Boot
// ─────────────────────────────────────────────

export interface AuthStatus {
	authenticated: boolean;
	authDisabled?: boolean;
	login?: string;
	expiresIn?: number;
}

/** Чем проверять логин: учётка роутера или Entware (/opt/etc/shadow). */
export type LoginMethod = 'router' | 'entware';

export interface LoginResult {
	success: boolean;
	login: string;
}

export interface BootStatus {
	initializing: boolean;
	remainingSeconds: number;
	phase: 'waiting' | 'starting' | 'ready';
	instanceId: string;
}

export interface UpdateInfo {
	candidateId?: string;
	upgradeId?: string;
	available: boolean;
	currentVersion: string;
	latestVersion?: string;
	checkedAt: string;
	checking: boolean;
	error?: string;
	warning?: string;
	/** Computed by the auto-install scheduler; absent when auto-install is disabled. */
	nextAutoInstallAt?: string;
	/** Absent until the first auto-install attempt has run. */
	lastAutoInstallAt?: string;
	/** opkg error lines when the last update was not installed and the daemon stayed alive. */
	upgradeError?: string;
	upgrading?: boolean;
	progress?: import('../api/events').UpdateProgressEvent;
	upgradeErrorHint?: 'dns' | 'space' | 'lock';
	upgradeErrorAt?: string;
}

/** Снимок настроек, который AWG Manager сохраняет перед установкой обновления. */
export interface UpdateSnapshot {
	id: string;
	createdAt: string;
	appVersion?: string;
	size: number;
}

export interface UpdateSnapshotsData {
	snapshots: UpdateSnapshot[];
	/** Сколько последних снимков хранится. */
	keep: number;
	/** Срок жизни снимка в днях; самый новый живёт до следующего обновления. */
	ttlDays: number;
}

export interface ChangelogGroup {
	heading: string;
	items: string[];
}

export interface ChangelogEntry {
	version: string;
	date: string;
	groups: ChangelogGroup[];
}

// #endregion

// #region DNS Proxy Info
// ─────────────────────────────────────────────

export interface DnsUpstream {
	address: string;
	port: number;
	encryption: 'DoT' | 'DoH' | 'plain';
	sni: string;
	scope: string; // 'all' | 'ru' | ...
	rSent: number;
	aRcvd: number;
	nxRcvd: number;
	medResp: string;
	avgResp: string;
	rank: number;
}

export interface DnsStaticRecord {
	host: string;
	type: 'A' | 'AAAA';
	value: string;
	flag: number;
}

export interface DnsRebind {
	enabled: boolean;
	nets: string[];
	excludes: string[];
}

export interface DnsProxyStat {
	totalRequests: number;
	proxyRequestsSent: number;
	cacheHitRatio: number;
	cacheHits: number;
	memory: string;
}

export interface DnsProxy {
	name: string;
	displayName: string;
	tcpPort: number;
	udpPort: number;
	stat: DnsProxyStat;
	upstreams: DnsUpstream[];
	staticRecords: DnsStaticRecord[];
	rebind: DnsRebind;
}

export interface DnsProxyInfo {
	proxies: DnsProxy[];
}

/** Ключ доступа к MCP-эндпоинту (без секрета). */
export interface McpKey {
	id: string;
	name: string;
	createdAt: string;
	/** Ключ только для чтения: инструменты MCP, меняющие роутер, ему запрещены. */
	readOnly?: boolean;
	lastUsedAt?: string;
}

/** Ответ создания ключа: `key` — plaintext, показывается один раз. */
export interface McpKeyCreated extends McpKey {
	key: string;
}

// #endregion

// ─────────────────────────────────────────────
// #region Бинари обфускаторов
// ─────────────────────────────────────────────

/** Подсистема, чьи бинари ставят/снимают ручками /obfuscator/install*. */
export type ObfuscatorSubsystem = 'obf-phobos';

/** Ответ GET /obfuscator/install/status. */
export interface ObfuscatorInstallStatus {
	hasDownload?: boolean;
	clearBlocked?: boolean;
	/** Исполняемый бинарь лежит на диске. */
	binariesPresent?: boolean;
	installAvailable?: boolean;
	installVersion?: string;
	installedVersion?: string;
	updateAvailable?: boolean;
	installing?: boolean;
	/** Туннели с этим обфускатором, включая выключенные: гейт удаления. */
	instances?: number;
}

// #endregion
