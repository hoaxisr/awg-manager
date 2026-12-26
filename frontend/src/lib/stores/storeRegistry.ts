import type { PollingStore } from './polling';
import { MODULE_RESOURCE_KEYS, type ModuleResourceKey } from '$lib/modules/resources';

/**
 * Ключи инвалидации ядра. Набор закрытый и равен `Resource::ALL`
 * (rust/crates/awgm-core/src/bus.rs) — сверяет `resource_keys_match_frontend_union`.
 */
export const CORE_RESOURCE_KEYS = ['modules', 'ports', 'publications', 'settings', 'tunnels'] as const;

/** Ключ ядра или модуля (lib/modules/resources.ts). */
export type ResourceKey = (typeof CORE_RESOURCE_KEYS)[number] | ModuleResourceKey;

const KNOWN_KEYS: ReadonlySet<string> = new Set([...CORE_RESOURCE_KEYS, ...MODULE_RESOURCE_KEYS]);

/** Ключи панели 2.x — до задачи 19. */
export type LegacyResourceKey =
	| 'servers'                     // ResourceServers
	| 'singbox.status'              // ResourceSingboxStatus
	| 'singbox.tunnels'             // ResourceSingboxTunnels
	| 'singbox.subscriptions'       // ResourceSingboxSubscriptions — любая запись подписки
	| 'singbox.proxies'             // ResourceSingboxProxies (no backend publisher yet — invalidate via store.refetch)
	| 'sysInfo'                     // ResourceSysInfo
	| 'pingcheck'                   // ResourcePingcheck
	| 'saveStatus'                  // ResourceSaveStatus
	| 'routing.accessPolicies'      // ResourceRoutingAccessPolicies
	| 'routing.policyDevices'       // ResourceRoutingPolicyDevices
	| 'routing.policyInterfaces'    // ResourceRoutingPolicyInterfaces
	| 'routing.clientRoutes'        // ResourceRoutingClientRoutes
	| 'routing.tunnels'             // ResourceRoutingTunnels
	| 'routing.autolistStatus'      // публикатора НЕТ: сателлит — внешний процесс, стор живёт на опросе
	| 'deviceproxy.config'           // ResourceDeviceProxyConfig   — also clears missing-target banner
	| 'deviceproxy.outbounds'       // публикатора НЕТ: ключ живёт ради invalidateAll() при выходе из отказа
	| 'deviceproxy.runtime'         // ResourceDeviceProxyRuntime
	| 'singbox.router.staging'      // emitted by emitStagingEvent — triggers loadStaging()
	| 'singbox.router.rules'        // emitted by emitRulesEvent — triggers singboxRouter.loadAll()
	| 'singbox.fakeip'              // ResourceSingboxFakeIP — конфиг FakeIP; перечитывает FakeIPPageShell
	| 'mcpKeys'                     // ResourceMcpKeys — ключи MCP-сервера
	| 'updateSnapshots'             // ResourceUpdateSnapshots — снимки настроек перед обновлением
	| 'bypass-set'                  // публикуется после наполнения AWGM-BYPASS (storeBypassSetOutcome)
	| 'firc'                        // ResourceFirc — состояние/настройки FIRC, установка рантайма
	| 'servers.ingress'             // ResourceServersIngress — VLESS, Telegram-прокси, CDN-диспетчер
	| 'keendnsCloud'                // ResourceKeenDNSCloud — модуль KeenDNS Cloud
	| 'singbox.router.desyncScan'   // ResourceSingboxDesyncScan — ход подбора desync
	| 'obfuscator.binaries'         // ResourceObfuscatorBinaries — установка/удаление бинарей wg-obfuscator
	| 'routesMigration';            // ResourceRoutesMigration — перенос правил NDMS в firc

/**
 * Resource key → list of polling stores. Multiple stores can register under
 * the same resource key (e.g. legacy deviceProxyConfig and new
 * deviceProxyInstances both subscribe to "deviceproxy.config" invalidations).
 * The SSE `resource:invalidated` handler iterates all registered stores and
 * calls `.invalidate()` on each.
 */
const registry = new Map<string, { store: PollingStore<unknown>; skipReason?: string }[]>();

/**
 * Register a polling store under a resource key. Call this once per store,
 * typically at store construction. Subsequent `invalidateResource(key)` calls
 * will trigger an immediate refetch on all stores registered for that key.
 * Typed by the key unions so typos become compile errors rather than silent
 * invalidation misses.
 *
 * `skipReason` — причина подсказки, по которой этот стор НЕ перезапрашивается
 * (остальные сторы под тем же ключом её получают). Нужна, когда ключ шире
 * того, что стор показывает: `pingcheck` приходит на каждую проверку, а
 * снимку туннелей важна только смена состояния.
 */
export function registerStore<T>(resource: ResourceKey | LegacyResourceKey, store: PollingStore<T>, skipReason?: string): void {
	const stores = registry.get(resource) ?? [];
	stores.push({ store: store as PollingStore<unknown>, skipReason });
	registry.set(resource, stores);
}

/**
 * Подписчики-функции. Нужны компонентам, у которых данные — локальный
 * `$state`, а не PollingStore: они перечитывают своё по подсказке вместо
 * таймера. Возвращает отписку — её отдают из `onMount`/`$effect`.
 */
const listeners = new Map<string, Set<(reason?: string) => void>>();

/**
 * Подписчиков-функций зовём не на каждую подсказку, а раз на пачку: одна
 * мутация на бэкенде часто даёт несколько подсказок подряд (хендлер + смена
 * рантайма), и без склейки каждая вела бы к своему перечитыванию. В вызов
 * уходит причина последней подсказки пачки.
 */
export const LISTENER_COALESCE_MS = 150;
const pendingListeners = new Map<string, { reason?: string }>();

function notifyListeners(resource: string, reason?: string): void {
	if (!listeners.get(resource)?.size) return;
	const pending = pendingListeners.get(resource);
	if (pending) {
		pending.reason = reason;
		return;
	}
	const entry: { reason?: string } = { reason };
	pendingListeners.set(resource, entry);
	setTimeout(() => {
		pendingListeners.delete(resource);
		for (const fn of listeners.get(resource) ?? []) fn(entry.reason);
	}, LISTENER_COALESCE_MS);
}

export function onResourceInvalidated(resource: ResourceKey | LegacyResourceKey, fn: (reason?: string) => void): () => void {
	const set = listeners.get(resource) ?? new Set();
	set.add(fn);
	listeners.set(resource, set);
	return () => {
		set.delete(fn);
	};
}

/**
 * Trigger `invalidate()` on all stores registered under `resource`.
 *
 * Accepts plain `string` because this is called from the SSE listener with
 * payload that is unknown at compile time. Незнакомый ключ — строка в консоль;
 * `x-…` — сторонний модуль, его ключей оболочка не знает.
 */
export function invalidateResource(resource: string, reason?: string): void {
	if (!KNOWN_KEYS.has(resource) && !resource.startsWith('x-')) {
		console.warn(`events: unknown resource key "${resource}"`);
	}
	for (const { store, skipReason } of registry.get(resource) ?? []) {
		if (skipReason && reason === skipReason) continue;
		store.invalidate();
	}
	notifyListeners(resource, reason);
}

/**
 * Invalidate every registered store. Called when the backend recovers
 * from a full outage (Tier 3 overlay) so all polling stores pick up
 * fresh state rather than keeping whatever cached data they had before
 * the outage.
 */
export function invalidateAll(): void {
	const seen = new Set<PollingStore<unknown>>();
	for (const stores of registry.values()) {
		for (const { store } of stores) {
			if (seen.has(store)) continue;
			seen.add(store);
			store.invalidate();
		}
	}
	for (const resource of listeners.keys()) notifyListeners(resource);
}
