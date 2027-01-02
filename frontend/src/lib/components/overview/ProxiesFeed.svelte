<!-- Прокси включённого движка для «Обзора». Код движка — в бандле компонента, входом `overview` (MODULES.md §6):
     грузится, только когда движок работает. -->
<script lang="ts" module>
	/** Компоненты, у бандла которых есть вход `overview`. */
	export const FEEDS = ['firc', 'shoes'];
</script>

<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
	import ComponentFeed from '$lib/shell/ComponentFeed.svelte';

	let { name, report }: { name: string; report: (view: OverviewProxies | null) => void } = $props();

	onDestroy(() => report(null));
</script>

<ComponentFeed {name} {report} />
