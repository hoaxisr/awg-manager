// SSE event payloads
import type {
	SingboxTraffic,
	SingboxDelayEvent,
	MonitoringSnapshot,
	SingboxRouterStatus,
	SingboxRouterRule,
	SingboxRouterRuleSet,
	SingboxRouterOutbound,
	SingboxRouterTransitionData,
	SystemStats,
} from '$lib/types';
import type { WarpFindJunkStatus, WarpScanStatus, WarpWatchStatus } from '$lib/types/warpscout';

export interface LogEntryEvent {
	timestamp: string;
	level: string;
	group: string;
	subgroup?: string;
	action: string;
	target: string;
	message: string;
	bucket: 'app' | 'singbox';
	/** Повтор, свёрнутый в существующую запись: счётчик и время последнего. */
	repeats?: number;
	lastSeen?: string;
}

export interface SystemBootingEvent {
	phase: 'waiting' | 'starting';
	remainingSeconds?: number;
}

// --- Incremental payloads ---

export interface TunnelTrafficEvent {
	id: string;
	rxBytes: number;
	txBytes: number;
	lastHandshake?: string;
	startedAt?: string;
}

export interface TunnelConnectivityEvent {
	id: string;
	connected: boolean;
	latency: number | null;
}

export interface PingCheckLogEvent {
	timestamp: string;
	tunnelId: string;
	tunnelName: string;
	success: boolean;
	latency: number;
	error: string;
	failCount: number;
	threshold: number;
	stateChange: string;
	backend?: string;
}

export interface GeoDownloadProgressEvent {
	url: string;
	fileType: 'geosite' | 'geoip';
	downloaded: number;
	total: number; // 0 when unknown
	phase: 'download' | 'validate' | 'done' | 'error';
	error?: string;
}

export interface UpdateProgressEvent {
	operationId?: string;
	sequence?: number;
	retryUntil?: number;
	phase: 'download' | 'retry' | 'install' | 'error';
	downloaded: number;
	total: number;
}

export interface SingboxInstallProgressEvent {
	operationId?: string;
	sequence?: number;
	retryUntil?: number;
	retryDelayMs?: number;
	op: 'install' | 'update';
	phase: 'download' | 'retry' | 'activate' | 'stop' | 'start' | 'done' | 'error';
	downloaded: number;
	total: number; // 0 when unknown
	error?: string;
}

export interface ResourceInvalidatedEvent {
	resource: string;
	reason?: string;
}

export interface SSEEventHandlers {
	// Connection lifecycle
	onConnected?: (data?: { ok?: boolean; instanceId?: string }) => void;
	onDisconnected?: () => void;
	/** Любая ошибка потока, в том числе перед автопереподключением. */
	onError?: () => void;

	// System events
	onSystemReady?: (data: { ok: boolean; instanceId: string }) => void;
	onSystemBooting?: (data: SystemBootingEvent) => void;
	onSystemStats?: (data: SystemStats) => void;

	// Incremental streams (push-only — no REST equivalent)
	onTunnelTraffic?: (data: TunnelTrafficEvent) => void;
	onTunnelConnectivity?: (data: TunnelConnectivityEvent) => void;
	onLogEntry?: (data: LogEntryEvent) => void;
	onPingCheckLog?: (data: PingCheckLogEvent) => void;

	// Sing-box streams (traffic + delay remain push-only)
	onSingboxTraffic?: (data: SingboxTraffic[]) => void;
	// Кумулятивные счётчики Clash за всю жизнь процесса (включая закрытые
	// соединения) — монотонны до рестарта движка.
	onSingboxTrafficTotals?: (data: { downloadTotal: number; uploadTotal: number }) => void;
	onSingboxDelay?: (data: SingboxDelayEvent) => void;
	onSingboxMemory?: (data: { memory: number }) => void;

	// Sing-box Router push events (status + rules/rule-sets/outbounds snapshots)
	onSingboxRouterStatus?: (data: SingboxRouterStatus) => void;
	onSingboxRouterTransition?: (data: SingboxRouterTransitionData) => void;
	onSingboxRouterRules?: (data: SingboxRouterRule[]) => void;
	onSingboxRouterRuleSets?: (data: SingboxRouterRuleSet[]) => void;
	onSingboxRouterOutbounds?: (data: SingboxRouterOutbound[]) => void;
	// NOTE: staging updates arrive via resource:invalidated ("singbox.router.staging"),
	// not as a direct push event. No onSingboxRouterStaging handler here.

	// Geo file download progress
	onGeoProgress?: (data: GeoDownloadProgressEvent) => void;

	// Sing-box install/update lifecycle progress
	onUpdateProgress?: (data: UpdateProgressEvent) => void;
	onSingboxInstallProgress?: (data: SingboxInstallProgressEvent) => void;

	// Generic resource invalidation hint (state-sync redesign)
	onResourceInvalidated?: (data: ResourceInvalidatedEvent) => void;

	// Device-proxy: selected outbound was deleted while the proxy was active.
	// Backend disables the proxy and emits this event so the UI can show a banner.
	onDeviceProxyMissingTarget?: (data: { wasTag: string }) => void;

	// Monitoring matrix snapshot (every scheduler tick).
	onMonitoringMatrixUpdate?: (data: MonitoringSnapshot) => void;

	// WARP-сканер: полный снимок скана, автоподбор маскировки и статус сторожа одного профиля.
	onWarpScoutScan?: (data: WarpScanStatus) => void;
	onWarpScoutFindJunk?: (data: WarpFindJunkStatus) => void;
	onWarpScoutWatchdog?: (data: WarpWatchStatus) => void;
}

export function parseConnectedEvent(data: string): { ok?: boolean; instanceId?: string } | undefined {
	try {
		const parsed: unknown = JSON.parse(data);
		if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return undefined;
		return parsed;
	} catch {
		return undefined;
	}
}

export function connectSSE(handlers: SSEEventHandlers): () => void {
	const es = new EventSource('/api/events');

	const handle = <T>(type: string, handler?: (data: T) => void) => {
		if (!handler) return;
		es.addEventListener(type, ((e: MessageEvent) => {
			try {
				// SSE payloads arrive as JSON strings; each handler declares its own
				// data shape on SSEEventHandlers, so narrow at this trust boundary.
				handler(JSON.parse(e.data) as T);
			} catch {
				/* ignore parse errors */
			}
		}) as EventListener);
	};

	// System events
	handle('system:ready', handlers.onSystemReady);
	handle('system:booting', handlers.onSystemBooting);
	handle('system:stats', handlers.onSystemStats);

	// Incremental streams
	handle('tunnel:traffic', handlers.onTunnelTraffic);
	handle('tunnel:connectivity', handlers.onTunnelConnectivity);
	handle('log:entry', handlers.onLogEntry);
	handle('pingcheck:log', handlers.onPingCheckLog);

	// Sing-box streams
	handle('singbox:traffic', handlers.onSingboxTraffic);
	handle('singbox:traffic-totals', handlers.onSingboxTrafficTotals);
	handle('singbox:delay', handlers.onSingboxDelay);
	handle('singbox:memory', handlers.onSingboxMemory);

	// Sing-box Router events
	handle('singbox-router:status', handlers.onSingboxRouterStatus);
	handle('singbox-router:transition', handlers.onSingboxRouterTransition);
	handle('singbox-router:rules', handlers.onSingboxRouterRules);
	handle('singbox-router:rulesets', handlers.onSingboxRouterRuleSets);
	handle('singbox-router:outbounds', handlers.onSingboxRouterOutbounds);
	// singbox-router:staging is NOT a direct push event; staging state arrives via
	// resource:invalidated → onResourceInvalidated → singboxRouter.loadStaging()

	// Geo data events
	handle('geo:progress', handlers.onGeoProgress);

	// Sing-box install/update progress
	handle('update:progress', handlers.onUpdateProgress);
	handle('singbox:install-progress', handlers.onSingboxInstallProgress);

	// Generic resource invalidation hint (state-sync redesign)
	handle('resource:invalidated', handlers.onResourceInvalidated);

	// Device-proxy missing-target notification
	handle('deviceproxy:missing-target', handlers.onDeviceProxyMissingTarget);

	// Monitoring matrix snapshots
	handle('monitoring:matrix-update', handlers.onMonitoringMatrixUpdate);

	// WARP-сканер
	handle('warpscout:scan', handlers.onWarpScoutScan);
	handle('warpscout:findjunk', handlers.onWarpScoutFindJunk);
	handle('warpscout:watchdog', handlers.onWarpScoutWatchdog);

	// Server sends "connected" event immediately on stream start
	es.addEventListener('connected', ((e: MessageEvent) => {
		const data = parseConnectedEvent(e.data);
		if (data) {
			handlers.onConnected?.(data);
		} else {
			handlers.onConnected?.();
		}
	}) as EventListener);

	es.onerror = () => {
		handlers.onError?.();
		if (es.readyState === EventSource.CLOSED) {
			handlers.onDisconnected?.();
		}
	};

	return () => es.close();
}
