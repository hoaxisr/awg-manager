// 2.x, до задачи 19.
/**
 * tunnels — polling store for the {tunnels, external, system} snapshot
 * that used to be delivered via SSE `snapshot:tunnels`.
 *
 * Polling cadence: 30s (live fields ride on `tunnel:traffic`). Components subscribe directly;
 * the SSE `resource:invalidated` hint (Resource="tunnels") triggers an
 * immediate refetch via the storeRegistry pipeline.
 *
 * Streams that remain on SSE (untouched by this store):
 *   - `tunnel:traffic`   — feeds the per-tunnel rate chart via
 *                          `feedTraffic()` in `lib/stores/traffic.ts`.
 *                          updateTraffic() here patches rx/tx/handshake
 *                          into the snapshot (both `tunnels` and `system`)
 *                          and resolves the event id to the key the
 *                          layout feeds the chart under.
 *   - `tunnel:connectivity` — feeds the `connectivityMap` side-channel
 *                          below; components read it to display the
 *                          connected/disconnected badge + latency.
 */
import { m } from '$lib/i18n';
import { writable, get } from 'svelte/store';
import { api } from '$lib/api/client';
import { clearTraffic } from '$lib/stores/traffic';
import { serverNow } from '$lib/utils/serverClock';
import { createPollingStore, type PollingStore, type PollingState } from './polling';
import { registerStore } from './storeRegistry';
import type {
	TunnelListItem,
	AWGTunnel,
	ExternalTunnel,
	SystemTunnel,
	DeleteResult,
	MonitoringSnapshot,
	ImportConfRequest,
} from '$lib/types';
import type { TunnelTrafficEvent } from '$lib/api/events';

export interface TunnelsSnapshot {
	tunnels: TunnelListItem[];
	external: ExternalTunnel[];
	system: SystemTunnel[];
}

// Туннели, чьё состояние в снимке уже неправда: операция идёт или только что
// закончилась, а снимок ещё прежний. Автопроверку связи по ним не запускаем.
const unsettled = writable<Set<string>>(new Set());

async function fetchTunnels(): Promise<TunnelsSnapshot> {
	// Только законченное ДО запроса: снимок, начатый посреди операции, о ней не знает.
	const running = get(operationsInProgress);
	const settled = [...get(unsettled)].filter((id) => !running.has(id));
	const snap = await api.getTunnelsAll();
	if (settled.length > 0) {
		unsettled.update((ids) => {
			const next = new Set(ids);
			// Пока ждали ответ, могла начаться новая операция над тем же туннелем.
			for (const id of settled) if (!get(operationsInProgress).has(id)) next.delete(id);
			return next;
		});
	}
	return snap;
}

const basePolling: PollingStore<TunnelsSnapshot> = createPollingStore<TunnelsSnapshot>(
	fetchTunnels,
	// Без таймера (F983): штамп рукопожатия sysfs-поллер кладёт в tunnel:traffic
	// раз в 30 с при открытой панели, остальное приходит подсказками ресурса.
	{ staleTime: 5_000 }
);

registerStore('tunnels', basePolling);
// Статус ping-check (failCount/restartCount, оранжевый индикатор) живёт в этом же
// снимке, а публикуется под СВОИМ ключом. Без второй регистрации он оживал только
// фоновым опросом, которого у стора больше нет.
// Но `pingcheck` приходит на КАЖДУЮ проверку каждого туннеля (это нужно таблице
// мониторинга, F364), а успешная проверка без отказов и лечения до неё статус и
// счётчики карточки не меняет — бэкенд помечает её причиной 'routine-check'
// (reasonRoutineCheck в internal/pingcheck/monitor.go). По ней полный снимок
// GET /api/tunnels/all не перезапрашиваем.
registerStore('pingcheck', basePolling, 'routine-check');

// ─────────────────────────────────────────────
// Operation guard (prevents double-fire of the same mutation)
// ─────────────────────────────────────────────
const operationsInProgress = writable<Set<string>>(new Set());

function startOperation(id: string): boolean {
	const current = get(operationsInProgress);
	if (current.has(id)) return false;
	operationsInProgress.update((ops) => new Set(ops).add(id));
	unsettled.update((ids) => new Set(ids).add(id));
	return true;
}

function endOperation(id: string): void {
	operationsInProgress.update((ops) => {
		const next = new Set(ops);
		next.delete(id);
		return next;
	});
}

/**
 * Операция над туннелем. Снимок перечитывается и после отказа: сервер мог
 * сделать часть работы, а до свежего снимка туннель остаётся в unsettled.
 * showsList — кнопка, начавшая операцию, показывает список (переключатель):
 * удачная операция ждёт свежий снимок, иначе он мелькнёт прежним положением.
 */
async function runOperation<T>(id: string, op: () => Promise<T>, showsList = false): Promise<T> {
	if (!startOperation(id)) {
		throw new Error(m.store_tunnels_operation_busy());
	}
	// Проверка, начатая до операции, расскажет уже о прошлом туннеле.
	bumpLinkGeneration(id);
	let done = false;
	try {
		const result = await op();
		done = true;
		return result;
	} finally {
		operationEndedAt.set(id, serverNow());
		endOperation(id);
		if (done && showsList) await basePolling.refetch();
		else basePolling.invalidate();
	}
}

// ─────────────────────────────────────────────
// Connectivity side-channel — derived from the monitoring matrix snapshot.
// The card reads `connectivityMap[tunnelId]`; the map is updated on every
// monitoring:matrix-update SSE event by picking the cell flagged isSelf
// (the per-tunnel connectivity-check probe). updateConnectivity() is still
// exported for the manual one-shot recheck button (api.checkConnectivity).
// ─────────────────────────────────────────────
interface LinkResult {
	connected: boolean;
	latency: number | null;
}

const connectivityMap = writable<Map<string, LinkResult>>(new Map());

// Когда итог получен. Туннель вне фонового обхода (исключён из мониторинга)
// иначе показывал бы последний удачный итог вечно.
const linkAt = new Map<string, number>();
// Когда закончилась последняя операция — по часам роутера, как и штамп замера.
const operationEndedAt = new Map<string, number>();
/** Дольше одна проверка обхода не длится: законченная раньше могла начаться до операции. */
const PROBE_MAX_MS = 10_000;
/** Обход идёт раз в минуту; три пропуска подряд — итог устарел. */
const LINK_TTL_MS = 180_000;

// Поколение связи туннеля: растёт на каждой операции над ним. Ответ проверки,
// начатой в прежнем поколении, — про туннель, которого уже нет.
const linkGenerations = new Map<string, number>();

function linkGeneration(id: string): number {
	return linkGenerations.get(id) ?? 0;
}

function bumpLinkGeneration(id: string): void {
	linkGenerations.set(id, linkGeneration(id) + 1);
}

/** generation — linkGeneration(id), взятое ДО проверки; устарело — итог отбрасывается. */
function updateConnectivity(id: string, generation: number, connected: boolean, latency: number | null): void {
	if (generation !== linkGeneration(id)) return;
	linkAt.set(id, Date.now());
	connectivityMap.update((m) => new Map(m).set(id, { connected, latency }));
}

function applyMatrixSnapshot(snap: MonitoringSnapshot): void {
	const next = new Map(get(connectivityMap));
	const now = Date.now();
	const busy = get(unsettled);
	for (const cell of snap.cells) {
		// Обход мог измерить туннель до операции, итога которой мы ещё не видели.
		if (!cell.isSelf || busy.has(cell.tunnelId)) continue;
		if (Date.parse(cell.ts) < (operationEndedAt.get(cell.tunnelId) ?? 0) + PROBE_MAX_MS) continue;
		next.set(cell.tunnelId, { connected: cell.ok, latency: cell.latencyMs });
		linkAt.set(cell.tunnelId, now);
	}
	// У туннеля вне обхода ячейки нет: прежний итог живёт, пока не устареет, —
	// потом watchLinkChecks спросит заново.
	for (const id of next.keys()) {
		if (now - (linkAt.get(id) ?? 0) > LINK_TTL_MS) next.delete(id);
	}
	connectivityMap.set(next);
}

// Туннель включили, выключили или удалили — прежний итог о нём уже неправда.
function forgetConnectivity(id: string): void {
	bumpLinkGeneration(id);
	connectivityMap.update((m) => {
		const next = new Map(m);
		next.delete(id);
		return next;
	});
}

function clearConnectivity(): void {
	connectivityMap.set(new Map());
}

// ─────────────────────────────────────────────
// Traffic stream bridge
// The NDMS traffic collector keys events by NDMS interface name (e.g.
// "Wireguard0" for NativeWG, or the kernel iface name for kernel mode).
// feedTraffic() needs the awg-manager tunnel ID so per-tunnel charts
// use a stable key. We resolve against the current polling snapshot.
// Returns null if no match (transient / unrelated iface).
// ─────────────────────────────────────────────
function updateTraffic(data: TunnelTrafficEvent): string | null {
	// peek, а не get: get(store) подписывается и отписывается, а это на
	// переходе subCount 0→1 запускает doFetch() по истёкшему staleTime (5 с).
	// updateTraffic зовётся на КАЖДОЕ событие tunnel:traffic, то есть примерно
	// раз в 5 с на туннель при любой открытой странице, — и на странице, не
	// подписанной на этот стор, заглядывание в снимок оборачивалось полным
	// GET /api/tunnels/all мимо всех гейтов, включая скрытую вкладку.
	const snap = basePolling.peek().data;
	const list = snap?.tunnels ?? [];
	let resolved: string | null = null;
	let patched = false;

	const tunnels = list.map((t) => {
		if (t.id !== data.id && t.ndmsName !== data.id && t.interfaceName !== data.id) return t;
		resolved = t.id;

		// Поля события кладём В СНИМОК, а не только резолвим по нему id.
		// Карточка показывает штамп рукопожатия и суммарные rx/tx именно
		// отсюда, а ресурс `tunnels` публикуется только на мутациях и сменах
		// состояния — пока туннель просто работает, снимок не обновляет никто.
		// Событие приходит каждые 5 с и несёт ровно эти поля, так что
		// опрашивать бэкенд ради них не нужно.
		//
		// Отсутствующее поле НЕ затирает прежнее значение: sysfs-поллер
		// (internal/traffic/sysfs_poller.go) кладёт lastHandshake только раз
		// в 30 с, и обнулять штамп по событию без него нельзя.
		const next = { ...t, rxBytes: data.rxBytes, txBytes: data.txBytes };
		if (data.lastHandshake) next.lastHandshake = data.lastHandshake;
		if (data.startedAt) next.startedAt = data.startedAt;
		patched = true;
		return next;
	});

	// Системные туннели метрик-поллер шлёт тем же событием под NDMS-именем.
	// Без этой ветки событие выбрасывалось, и их карточка и график жили
	// только фоновым опросом раз в 30 с (F466, #950).
	const system = (snap?.system ?? []).map((st) => {
		if (resolved !== null || st.id !== data.id || !st.peer) return st;
		resolved = st.id;
		patched = true;
		const peer = { ...st.peer, rxBytes: data.rxBytes, txBytes: data.txBytes };
		if (data.lastHandshake) peer.lastHandshake = data.lastHandshake;
		return { ...st, peer };
	});

	if (patched && snap) {
		basePolling.applyMutationResponse({ ...snap, tunnels, system });
	}
	return resolved;
}

// ─────────────────────────────────────────────
// Mutation helpers (wrap api + invalidate)
// ─────────────────────────────────────────────
type CreateResult = AWGTunnel & { warnings?: string[] };

// needsRestart — правка убрала параметр из .conf работающего kernel-туннеля:
// ядро держит прежнее значение до перезапуска (#1210).
type UpdateResult = AWGTunnel & { needsRestart?: boolean };

async function updateTunnel(id: string, tunnel: Partial<AWGTunnel>): Promise<UpdateResult> {
	const updated = await api.updateTunnel(id, tunnel);
	basePolling.invalidate();
	return updated;
}

function remove(id: string): Promise<DeleteResult> {
	return runOperation(id, async () => {
		const result = await api.deleteTunnel(id);
		if (result.success && result.verified) {
			clearTraffic(id);
			forgetConnectivity(id);
		}
		return result;
	});
}

function start(id: string): Promise<void> {
	return runOperation(id, async () => {
		await api.startTunnel(id);
		forgetConnectivity(id);
	}, true);
}

function stop(id: string): Promise<void> {
	return runOperation(id, async () => {
		await api.stopTunnel(id);
		forgetConnectivity(id);
	}, true);
}

function restart(id: string): Promise<void> {
	return runOperation(id, async () => {
		await api.restartTunnel(id);
		forgetConnectivity(id);
	});
}

async function importConfig(req: ImportConfRequest): Promise<CreateResult> {
	const tunnel = (await api.importConfig(req)) as CreateResult;
	basePolling.invalidate();
	return tunnel;
}

async function adoptExternal(
	interfaceName: string,
	content: string,
	name?: string
): Promise<CreateResult> {
	const tunnel = (await api.adoptExternalTunnel(interfaceName, content, name)) as CreateResult;
	basePolling.invalidate();
	return tunnel;
}

// ─────────────────────────────────────────────
// Public store surface — polling contract + legacy helpers
// ─────────────────────────────────────────────
export interface TunnelsStore extends PollingStore<TunnelsSnapshot> {
	connectivityMap: { subscribe: typeof connectivityMap.subscribe };
	/** Туннели с идущей операцией или ещё не перечитанным после неё снимком. */
	unsettled: { subscribe: typeof unsettled.subscribe };
	linkGeneration: typeof linkGeneration;
	updateConnectivity: typeof updateConnectivity;
	applyMatrixSnapshot: typeof applyMatrixSnapshot;
	clearConnectivity: () => void;
	updateTraffic: typeof updateTraffic;
	update: typeof updateTunnel;
	remove: typeof remove;
	start: typeof start;
	stop: typeof stop;
	restart: typeof restart;
	importConfig: typeof importConfig;
	adoptExternal: typeof adoptExternal;
}

export const tunnels: TunnelsStore = {
	subscribe: basePolling.subscribe,
	peek: basePolling.peek,
	load: basePolling.load,
	refetch: basePolling.refetch,
	invalidate: basePolling.invalidate,
	applyMutationResponse: basePolling.applyMutationResponse,
	connectivityMap: { subscribe: connectivityMap.subscribe },
	unsettled: { subscribe: unsettled.subscribe },
	linkGeneration,
	updateConnectivity,
	applyMatrixSnapshot,
	clearConnectivity,
	updateTraffic,
	update: updateTunnel,
	remove,
	start,
	stop,
	restart,
	importConfig,
	adoptExternal,
};

// Re-export the polling state type so callers know what $tunnels yields.
export type { PollingState };
