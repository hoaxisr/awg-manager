// Frontend polling stores for the device proxy feature:
//   - config (без таймера): reflects persisted Config; SSE-invalidated by
//     resource:invalidated{resource:"deviceproxy.config"}.
//   - outbounds: available outbound tags for the dropdowns — своего
//     публикатора у каталога нет.
//   - runtime (без таймера): live selector.now + persisted default for
//     the "Активный туннель" card; SSE-invalidated by
//     resource:invalidated{resource:"deviceproxy.runtime"}, в том числе
//     сторожем движка на смене живости.
//   - instances (без таймера): list of all proxy instances for multi-instance UI.
import { writable } from 'svelte/store';
import { api } from '$lib/api/client';
import { createPollingStore, type PollingStore } from './polling';
import { registerStore } from './storeRegistry';
import type { DeviceProxyConfig, DeviceProxyInstance, DeviceProxyOutbound, DeviceProxyRuntime } from '$lib/types';

export const deviceProxyConfig: PollingStore<DeviceProxyConfig> = createPollingStore<DeviceProxyConfig>(
	() => api.getDeviceProxyConfig(),
	{ staleTime: 30_000 },
);
registerStore('deviceproxy.config', deviceProxyConfig);

export const deviceProxyInstances: PollingStore<DeviceProxyInstance[]> = createPollingStore<DeviceProxyInstance[]>(
	() => api.listDeviceProxyInstances(),
	{ staleTime: 30_000 },
);
registerStore('deviceproxy.config', deviceProxyInstances);

// Каталог выходов — дорогой запрос (backend enumerate() дёргает полный RCI
// show/interface).
export const deviceProxyOutbounds: PollingStore<DeviceProxyOutbound[]> = createPollingStore<DeviceProxyOutbound[]>(
	() => api.listDeviceProxyOutbounds(),
	{ staleTime: 60_000 },
);
// Регистрация нужна НЕ ради SSE — точечной инвалидации у каталога нет и
// бэкенд такого ключа не публикует (см. пометку у ключа в storeRegistry).
// Она нужна ради invalidateAll(): при выходе из Tier-3 отказа каталог
// обязан перечитаться сразу.
registerStore('deviceproxy.outbounds', deviceProxyOutbounds);

export const deviceProxyRuntime: PollingStore<DeviceProxyRuntime> = createPollingStore<DeviceProxyRuntime>(
	() => api.getDeviceProxyRuntime(),
	{ staleTime: 5_000 },
);
registerStore('deviceproxy.runtime', deviceProxyRuntime);

// missingTarget holds the tag name of the outbound that was deleted while
// the proxy was active. Set by the deviceproxy:missing-target SSE event,
// cleared when resource:invalidated{resource:"deviceproxy.config"} arrives
// (which the backend publishes immediately after disabling and saving).
export const deviceProxyMissingTarget = writable<string | null>(null);

export function setDeviceProxyMissingTarget(wasTag: string): void {
	deviceProxyMissingTarget.set(wasTag);
	// Also kick both polling stores so the UI reflects the disabled state.
	deviceProxyConfig.invalidate();
	deviceProxyInstances.invalidate();
	deviceProxyOutbounds.invalidate();
}

export function clearDeviceProxyMissingTarget(): void {
	deviceProxyMissingTarget.set(null);
}
