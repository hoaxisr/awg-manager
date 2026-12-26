<script lang="ts">
	// Тестовый хост для OverviewGrid.test.ts: карточки с подписью-телом.
	import OverviewCard from './OverviewCard.svelte';
	import OverviewGrid from './OverviewGrid.svelte';
	import type { OverviewCardId } from './cardOrder';

	let { ids = ['tunnels', 'traffic', 'system', 'routing'] }: { ids?: OverviewCardId[] } = $props();
</script>

{#snippet card(id: OverviewCardId)}
	<OverviewCard {id} title={id} href={'/' + id}>
		<p>body-{id}</p>
	</OverviewCard>
{/snippet}

<OverviewGrid {ids} {card} />
