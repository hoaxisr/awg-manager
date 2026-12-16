<!-- Сетка «Обзора»: две колонки (на узком экране одна), порядок — overviewOrder.
     Бросок карточки на другую ставит её перед целью. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { DEFAULT_ORDER, overviewOrder, type OverviewCardId } from './cardOrder';

	interface Props {
		/** Тело ячейки по id карточки. */
		card: Snippet<[OverviewCardId]>;
	}

	let { card }: Props = $props();

	function onDrop(e: DragEvent, target: OverviewCardId): void {
		e.preventDefault();
		const dragged = e.dataTransfer?.getData('text/plain') as OverviewCardId | undefined;
		if (dragged && DEFAULT_ORDER.includes(dragged)) overviewOrder.place(dragged, target);
	}
</script>

<div class="ov-grid">
	{#each $overviewOrder as id (id)}
		<div class="ov-cell" data-card-id={id} role="listitem" ondragover={(e) => e.preventDefault()} ondrop={(e) => onDrop(e, id)}>
			{@render card(id)}
		</div>
	{/each}
</div>

<style>
	.ov-grid {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 1rem;
	}
	@media (max-width: 960px) {
		.ov-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
