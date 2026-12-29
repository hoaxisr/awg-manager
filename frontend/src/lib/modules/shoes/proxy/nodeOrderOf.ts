// Порядок узлов прокси для карточки «Узлы»: что закрепить — считает `pinning`, пишет стор.
import type { NodeOrder } from '$lib/components/routing/proxy';
import type { Proxy } from './api';
import type { ProxyPageStore } from './page.svelte';
import { pinnedAfterMove, putFirst, unpin } from './pinning';

export function nodeOrderOf(store: ProxyPageStore, proxy: Proxy): NodeOrder {
	const save = (next: string[]) => store.pin(proxy.id, next);
	return {
		pinned: new Set(proxy.nodeOrder),
		busy: store.pending.has(`pin:${proxy.id}`),
		onmove: (key, target, edge) => {
			const next = pinnedAfterMove(proxy.nodes.map((n) => n.key), proxy.nodeOrder, key, target, edge);
			return next && save(next);
		},
		onfirst: (key) => void save(putFirst(proxy.nodeOrder, key)),
		onreturn: (key) => void save(unpin(proxy.nodeOrder, key)),
		onreset: () => void save([]),
	};
}
