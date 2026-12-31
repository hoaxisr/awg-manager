// Прокси для устройств вместе с их живым состоянием — для карточек
// «Inbounds» (Sing-box и FakeIP). Таймера нет: и конфиг, и runtime бэкенд
// объявляет сам (deviceproxy.config / deviceproxy.runtime), в том числе когда
// прокси выключился из-за пропавшего выхода.
import { api } from '$lib/api/client';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';
import type { DeviceProxyInstance, DeviceProxyRuntime } from '$lib/types';

export interface DeviceProxyState {
	instance: DeviceProxyInstance;
	runtime: DeviceProxyRuntime;
}

export const deviceProxyStates = createPollingStore<DeviceProxyState[]>(
	async () =>
		Promise.all(
			(await api.listDeviceProxyInstances()).map(async (instance) => ({
				instance,
				runtime: await api
					.getDeviceProxyInstanceRuntime(instance.id)
					.catch((): DeviceProxyRuntime => ({ alive: false, activeTag: '', defaultTag: '' })),
			})),
		),
	{ staleTime: 5_000, pollInterval: 0 },
);
registerStore('deviceproxy.config', deviceProxyStates);
registerStore('deviceproxy.runtime', deviceProxyStates);
