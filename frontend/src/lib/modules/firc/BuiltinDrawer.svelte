<!-- Встроенные способы: что каждый делает. Выбирает их обход сам или правило группы. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import Details from '$lib/components/routing/Details.svelte';
	import { SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Strategy } from './desyncTypes';
	import { describe } from './strategyDetails';
	import { partWords, wayName } from './strategyWords';

	let { strategies, onclose }: { strategies: Strategy[]; onclose: () => void } = $props();

	const parts = $derived([
		[m.m_firc_ways_for_sites(), strategies.filter((s) => s.kind === 'golden' || s.kind === 'silver')] as const,
		[m.m_firc_ways_for_quic(), strategies.filter((s) => s.kind === 'quic')] as const,
	]);
</script>

<SideDrawer open title={m.m_firc_ways_builtin()} onClose={onclose}>
	{#each parts as [title, rows] (title)}
		<h3 class="kv-title">{title}</h3>
		{#each rows as row (row.id)}
			<CardRow title={wayName(row.id)} note={partWords(row.parts) || undefined}>
				{#snippet below()}<Details plain text={describe(row.parts)} />{/snippet}
			</CardRow>
		{/each}
	{/each}
</SideDrawer>

<style>
	h3 {
		margin: 12px 0 4px;
		font-size: 15px;
	}
</style>
