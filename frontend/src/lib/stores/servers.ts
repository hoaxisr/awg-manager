import { api } from '$lib/api/client';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';
import type { WireguardServer, ManagedServer, ManagedServerStats } from '$lib/types';

export interface ServersSnapshot {
	servers: WireguardServer[];
	managed: ManagedServer[];
	managedStats: Record<string, ManagedServerStats>;
}

export const servers = createPollingStore<ServersSnapshot>(() => api.getAllServers(), {
	staleTime: 5_000,
});

registerStore('servers', servers);
