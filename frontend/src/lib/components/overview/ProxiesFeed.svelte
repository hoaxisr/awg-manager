<!-- Прокси включённого движка для «Обзора». Код движка грузится, только когда тот работает: бандл компонента — его входом
     `overview` (MODULES.md §6), у остальных — отдельным куском (scripts/split-ui.mjs относит его к модулю). -->
<script lang="ts" module>
	import type { Component } from 'svelte';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';

	type Report = (view: OverviewProxies | null) => void;
	type Feed = Component<{ report: Report }>;

	export const FEEDS: Record<string, 'bundle' | (() => Promise<{ default: Feed }>)> = {
		firc: () => import('$lib/modules/firc/OverviewProxies.svelte'),
		shoes: () => import('$lib/modules/shoes/OverviewProxies.svelte'),
	};
</script>

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import ComponentFeed from '$lib/shell/ComponentFeed.svelte';

	let { name, report }: { name: string; report: Report } = $props();

	const feed = $derived(FEEDS[name]);
	let Loaded = $state.raw<Feed | null>(null);

	onMount(() => {
		if (feed === 'bundle') return;
		// Кусок не загрузился — карточки просто нет.
		void feed().then(
			(module) => (Loaded = module.default),
			() => {},
		);
	});
	onDestroy(() => report(null));
</script>

{#if feed === 'bundle'}<ComponentFeed {name} {report} />{:else if Loaded}<Loaded {report} />{/if}
