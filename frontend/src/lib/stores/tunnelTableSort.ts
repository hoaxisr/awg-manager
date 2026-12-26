import { AWG_TUNNEL_SORT_DEFAULTS } from '$lib/utils/tunnelTableSort';
import { cycleTableSort } from '$lib/utils/tableSort';
import { createSortStore } from './sortStore';

export type AwgTunnelSortKey = 'name' | 'status' | 'endpoint' | 'traffic' | 'handshake';

function createTunnelTableSortStore<T extends string>(
	storageKey: string,
	validKeys: readonly T[],
	defaults: Record<T, boolean>,
) {
	const store = createSortStore<T>(storageKey, validKeys, defaults);
	return {
		subscribe: store.subscribe,
		toggleSort(key: T) {
			store.mutate((state) => cycleTableSort(state, key));
		},
		setSortBy(key: T | null) {
			store.mutate(() => ({
				sortBy: key,
				sortAsc: key ? defaults[key] : true,
			}));
		},
		toggleDir() {
			store.mutate((state) =>
				state.sortBy ? { ...state, sortAsc: !state.sortAsc } : state,
			);
		},
	};
}

export const awgTunnelTableSort = createTunnelTableSortStore<AwgTunnelSortKey>(
	'awgm:tunnels:awg-table-sort',
	['name', 'status', 'endpoint', 'traffic', 'handshake'],
	AWG_TUNNEL_SORT_DEFAULTS,
);
