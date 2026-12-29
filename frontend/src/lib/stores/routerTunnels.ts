// Туннели роутера: перечитываются по подсказке `router-tunnels` и на `connected`, опроса нет.
import { listRouterTunnels, type RouterTunnel } from '$lib/api/routerTunnels';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const routerTunnels = createPollingStore<RouterTunnel[]>(listRouterTunnels, { staleTime: 5_000 });

registerStore('router-tunnels', routerTunnels);
