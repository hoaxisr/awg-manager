/**
 * systemInfo — store for /api/system/info. Таймера нет: страница настроек
 * обновляет телеметрию своим шагом 120 с (startVisiblePoll), а остальным
 * хватает выборки при подписке и события.
 *
 * Exposes `PollingState<SystemInfo>` via `.subscribe` so callers read
 * `$systemInfo.data?.routerIP` etc. Subscribed globally in +layout.svelte
 * while authenticated; individual pages do not need to subscribe again.
 *
 * Invalidation hook: SSE `resource:invalidated` with Resource="sysInfo"
 * triggers an immediate refetch via the store registry.
 */
import { api } from '$lib/api/client';
import { createPollingStore, type PollingStore } from './polling';
import { registerStore } from './storeRegistry';
import type { SystemInfo } from '$lib/types';

export const systemInfo: PollingStore<SystemInfo> = createPollingStore<SystemInfo>(() => api.getSystemInfo(), {
	staleTime: 30_000,
	pollInterval: 0,
});

registerStore('sysInfo', systemInfo);
