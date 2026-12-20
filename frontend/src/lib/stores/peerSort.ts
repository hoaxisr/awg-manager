import { PEER_SORT_DEFAULTS, type PeerSortKey } from '$lib/utils/peerSort';
import { cycleTableSort } from '$lib/utils/tableSort';
import { createSortStore } from './sortStore';

const store = createSortStore<PeerSortKey>(
	'awg-manager-peer-sort',
	['name', 'traffic', 'ip', 'endpoint', 'handshake'],
	PEER_SORT_DEFAULTS,
);

export const peerSort = {
	subscribe: store.subscribe,
	toggleSort(key: PeerSortKey) {
		store.mutate((state) => cycleTableSort(state, key));
	},
};
