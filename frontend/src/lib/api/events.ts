// Поток событий ядра (panel.md B29–B34): один на вкладку. Ниже — клиент 2.x, удаляется с оболочкой 2.x.
import { version } from '$app/environment';
import { get } from 'svelte/store';
import { coreAuth } from '$lib/stores/coreAuth';
import { link, mismatch } from '$lib/stores/link';
import { invalidateAll, invalidateResource } from '$lib/stores/storeRegistry';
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

/** Та же пауза, что `retry` ядра (SSE_RETRY в http.rs): не растёт. */
const REOPEN_MS = 2000;
const RELOADED_FOR = 'awgm-reloaded-for';

let stream: EventSource | null = null;
const subscribers = new Set<[name: string, listener: (e: MessageEvent<string>) => void]>();

/** Поток данных: ключ ядра (`modules:progress`) или `<модуль>.<поток>`; живёт и через переподключения. Возвращает отписку. */
export function onStream(name: string, fn: (data: unknown) => void): () => void {
	const sub: [string, (e: MessageEvent<string>) => void] = [name, (e) => fn(JSON.parse(e.data))];
	subscribers.add(sub);
	stream?.addEventListener(...sub);
	return () => {
		subscribers.delete(sub);
		stream?.removeEventListener(...sub);
	};
}

/** Одна перезагрузка на версию ядра: не помогла — файлы панели на роутере и правда другие. */
function checkVersion(core: string) {
	if (core === version) {
		mismatch.set(null);
	} else if (sessionStorage.getItem(RELOADED_FOR) === core) {
		mismatch.set({ shell: version, core });
	} else {
		sessionStorage.setItem(RELOADED_FOR, core);
		location.reload();
	}
}

/** Поток открыт, пока есть вход и вкладка видна. Возвращает остановку. */
export function startEvents({ source = (url: string) => new EventSource(url) } = {}): () => void {
	let timer: ReturnType<typeof setTimeout> | undefined;

	function open() {
		const es = source('/api/events');
		stream = es;
		es.addEventListener('connected', (e: MessageEvent<string>) => {
			// Не `open`: ядро при остановке отвечает пустым потоком.
			link.set('up');
			checkVersion((JSON.parse(e.data) as { version: string }).version);
			invalidateAll();
		});
		es.addEventListener('resource:invalidated', (e: MessageEvent<string>) => {
			const { resource, reason } = JSON.parse(e.data) as ResourceInvalidatedEvent;
			invalidateResource(resource, reason);
		});
		es.addEventListener('error', () => {
			link.set('down');
			if (es.readyState === es.CLOSED) void refused(es);
		});
		for (const sub of subscribers) es.addEventListener(...sub);
	}

	/** После отказа браузер сам не вернётся (B32). Входа нет — поток закроет подписка на coreAuth. */
	async function refused(es: EventSource) {
		await coreAuth.check().catch(() => {});
		if (stream === es) timer = setTimeout(open, REOPEN_MS);
	}

	function close() {
		clearTimeout(timer);
		stream?.close();
		stream = null;
	}

	function sync() {
		const { authenticated } = get(coreAuth);
		// Полоса — о потоке этого входа: следующему она не достаётся.
		if (!authenticated) link.set('up');
		if (!authenticated || document.hidden) close();
		else if (!stream) open();
	}

	const unsubscribe = coreAuth.subscribe(sync);
	document.addEventListener('visibilitychange', sync);
	return () => {
		unsubscribe();
		document.removeEventListener('visibilitychange', sync);
		close();
	};
}

// --- Клиент 2.x ---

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

export interface SingboxInstallProgressEvent {
	op: 'install' | 'update';
	phase: 'download' | 'activate' | 'stop' | 'start' | 'done' | 'error';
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
	onSingboxInstallProgress?: (data: SingboxInstallProgressEvent) => void;

	// Generic resource invalidation hint (state-sync redesign)
	onResourceInvalidated?: (data: ResourceInvalidatedEvent) => void;

	// Device-proxy: selected outbound was deleted while the proxy was active.
	// Backend disables the proxy and emits this event so the UI can show a banner.
	onDeviceProxyMissingTarget?: (data: { wasTag: string }) => void;

	// Monitoring matrix snapshot (every scheduler tick).
	onMonitoringMatrixUpdate?: (data: MonitoringSnapshot) => void;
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
	handle('singbox:install-progress', handlers.onSingboxInstallProgress);

	// Generic resource invalidation hint (state-sync redesign)
	handle('resource:invalidated', handlers.onResourceInvalidated);

	// Device-proxy missing-target notification
	handle('deviceproxy:missing-target', handlers.onDeviceProxyMissingTarget);

	// Monitoring matrix snapshots
	handle('monitoring:matrix-update', handlers.onMonitoringMatrixUpdate);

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
