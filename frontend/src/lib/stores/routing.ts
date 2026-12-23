/**
 * routing — five per-section polling stores + a derived `routing`
 * composite that preserves the monolithic shape older pages read as
 * `$routing.accessPolicies`, etc.
 *
 * Таймера у секций нет: обновление идёт по событию. Backend
 * mutations publish `resource:invalidated` hints keyed by
 * ResourceRoutingXxx; the storeRegistry wiring triggers an immediate
 * refetch of only the affected section.
 */
import { derived, type Readable } from 'svelte/store';
import { api } from '$lib/api/client';
import { createPollingStore, type PollingStore, type PollingState } from './polling';
import { registerStore, type ResourceKey } from './storeRegistry';
import type {
	AccessPolicy,
	PolicyDevice,
	PolicyGlobalInterface,
	ClientRoute,
	RoutingTunnel,
} from '$lib/types';

function createSection<T>(load: () => Promise<T[]>, resourceKey: ResourceKey): PollingStore<T[]> {
	const store = createPollingStore<T[]>(async () => (await load()) ?? [], {
		staleTime: 30_000,
		pollInterval: 0,
	});
	registerStore(resourceKey, store);
	return store;
}

export const accessPoliciesStore = createSection<AccessPolicy>(() => api.listAccessPolicies(), 'routing.accessPolicies');
export const policyDevicesStore = createSection<PolicyDevice>(() => api.listPolicyDevices(), 'routing.policyDevices');
export const policyInterfacesStore = createSection<PolicyGlobalInterface>(() => api.listPolicyInterfaces(), 'routing.policyInterfaces');
export const clientRoutesStore = createSection<ClientRoute>(() => api.listClientRoutes(), 'routing.clientRoutes');
export const routingTunnelsStore = createSection<RoutingTunnel>(() => api.listRoutingTunnels(), 'routing.tunnels');

/** First successful fetch or terminal error — section can render cached/empty body. */
function sectionFetched(s: PollingState<unknown>): boolean {
	return s.lastFetchedAt > 0 || s.status === 'error';
}

export const routingClientVpnTabReady = derived(
	[clientRoutesStore, policyDevicesStore, routingTunnelsStore],
	([cr, pd, t]) => sectionFetched(cr) && sectionFetched(pd) && sectionFetched(t)
);

export type RoutingComposite = {
	accessPolicies: AccessPolicy[];
	policyDevices: PolicyDevice[];
	policyInterfaces: PolicyGlobalInterface[];
	clientRoutes: ClientRoute[];
	tunnels: RoutingTunnel[];
	loaded: boolean;
	missing: string[];
};

export const routing: Readable<RoutingComposite> = derived(
	[
		accessPoliciesStore,
		policyDevicesStore,
		policyInterfacesStore,
		clientRoutesStore,
		routingTunnelsStore,
	],
	([a, pd, pi, cr, rt]) => {
		const missing: string[] = [];
		if (a.status === 'error') missing.push('accessPolicies');
		if (pd.status === 'error') missing.push('policyDevices');
		if (pi.status === 'error') missing.push('policyInterfaces');
		if (cr.status === 'error') missing.push('clientRoutes');
		if (rt.status === 'error') missing.push('tunnels');
		return {
			accessPolicies: a.data ?? [],
			policyDevices: pd.data ?? [],
			policyInterfaces: pi.data ?? [],
			clientRoutes: cr.data ?? [],
			tunnels: rt.data ?? [],
			loaded: [a, pd, pi, cr, rt].every(
				(x) => x.lastFetchedAt > 0 || x.status === 'error'
			),
			missing,
		};
	}
);

/**
 * subscribeRouting — convenience helper that subscribes to every section
 * store with a no-op listener. Pages that want all five sections can
 * call this once in `onMount` and the returned function on `onDestroy`.
 * Each subscribe triggers the polling lifecycle (initial fetch + interval).
 */
export function subscribeRouting(): () => void {
	const unsubs = [
		accessPoliciesStore.subscribe(() => {}),
		policyDevicesStore.subscribe(() => {}),
		policyInterfacesStore.subscribe(() => {}),
		clientRoutesStore.subscribe(() => {}),
		routingTunnelsStore.subscribe(() => {}),
	];
	return () => unsubs.forEach((u) => u());
}

/**
 * invalidateAllRouting — triggers immediate refetch across every routing
 * section store. Used by the `/api/routing/refresh` button handler so
 * the user sees fresh data even when some sections previously errored.
 */
export function invalidateAllRouting(): void {
	accessPoliciesStore.invalidate();
	policyDevicesStore.invalidate();
	policyInterfacesStore.invalidate();
	clientRoutesStore.invalidate();
	routingTunnelsStore.invalidate();
	// Без подписчиков (уровень ниже expert) только помечает устаревшим.
}
