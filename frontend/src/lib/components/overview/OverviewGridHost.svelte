<script lang="ts">
	// Тестовый хост для OverviewGrid.test.ts: четыре карточки с подписью-телом.
	import OverviewCard from './OverviewCard.svelte';
	import OverviewGrid from './OverviewGrid.svelte';
	import type { OverviewCardId } from './cardOrder';
</script>

{#snippet card(id: OverviewCardId)}
	<OverviewCard {id} title={id} href={'/' + id}>
		<p>body-{id}</p>
	</OverviewCard>
{/snippet}

<OverviewGrid {card} />
