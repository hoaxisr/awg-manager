<!-- Прокси shoes для «Обзора»: те же сторы и та же запись, что на странице «Прокси». -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
	import { ProxyPageStore } from './proxy/page.svelte';
	import { proxyErrorText } from './proxy/proxyWords';
	import { overviewRows } from './proxy/overviewRows';

	let { report }: { report: (view: OverviewProxies | null) => void } = $props();

	const store = new ProxyPageStore();
	onMount(() => untrack(() => store.start()));

	const HREF = '/engine/shoes/proxy';

	$effect(() => {
		const list = store.proxies.list;
		// Без права на маршруты движок выключен.
		report(
			store.state?.right.held && list?.length
				? {
						rows: overviewRows(list, store.nodes, store.state.ready, store.pending),
						href: HREF,
						add: `${HREF}?add`,
						error: store.error === null ? undefined : proxyErrorText(store.error, store.model ?? undefined),
						toggle: (id, on) => void store.update(id, { enabled: on }),
					}
				: null,
		);
	});
</script>
