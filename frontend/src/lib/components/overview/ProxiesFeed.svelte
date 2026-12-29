<!-- Прокси включённого движка для «Обзора». Код модуля — отдельным куском и только когда модуль
     работает (scripts/split-ui.mjs относит его к модулю): в общий чанк он не идёт. -->
<script lang="ts" module>
	import type { Component } from 'svelte';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';

	type Feed = Component<{ report: (view: OverviewProxies | null) => void }>;

	export const FEEDS: Record<string, () => Promise<{ default: Feed }>> = {
		firc: () => import('$lib/modules/firc/OverviewProxies.svelte'),
		shoes: () => import('$lib/modules/shoes/OverviewProxies.svelte'),
	};
</script>

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';

	let { name, report }: { name: string; report: (view: OverviewProxies | null) => void } = $props();

	let Loaded = $state.raw<Feed | null>(null);

	onMount(() => {
		// Кусок не загрузился — карточки просто нет.
		void FEEDS[name]().then(
			(module) => (Loaded = module.default),
			() => {},
		);
	});
	onDestroy(() => report(null));
</script>

{#if Loaded}<Loaded {report} />{/if}
