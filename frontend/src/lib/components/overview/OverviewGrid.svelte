<!-- «Обзор»: две независимые колонки как у роутера (на телефоне одна), порядок — overviewOrder:
     чётные индексы слева, нечётные справа. Бросок карточки на другую ставит её перед целью. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { readTunnelMobileLayout, subscribeTunnelMobileLayout } from '$lib/constants/singboxLayout';
	import { DEFAULT_ORDER, overviewOrder, type OverviewCardId } from './cardOrder';

	interface Props {
		/** Тело ячейки по id карточки. */
		card: Snippet<[OverviewCardId]>;
	}

	let { card }: Props = $props();

	let mobile = $state(readTunnelMobileLayout());
	$effect(() => subscribeTunnelMobileLayout((v) => (mobile = v)));

	const columns = $derived(
		mobile ? [$overviewOrder] : [$overviewOrder.filter((_, i) => i % 2 === 0), $overviewOrder.filter((_, i) => i % 2 === 1)],
	);

	function onDrop(e: DragEvent, target: OverviewCardId): void {
		e.preventDefault();
		const dragged = e.dataTransfer?.getData('text/plain') as OverviewCardId | undefined;
		if (dragged && DEFAULT_ORDER.includes(dragged)) overviewOrder.place(dragged, target);
	}
</script>

<div class="ov-grid">
	{#each columns as ids, c (c)}
		<div class="ov-col">
			{#each ids as id (id)}
				<div class="ov-cell" data-card-id={id} role="listitem" ondragover={(e) => e.preventDefault()} ondrop={(e) => onDrop(e, id)}>
					{@render card(id)}
				</div>
			{/each}
		</div>
	{/each}
</div>

<style>
	.ov-grid {
		display: flex;
		align-items: flex-start;
		gap: 1rem;
	}
	.ov-col {
		display: flex;
		flex: 1 1 0;
		flex-direction: column;
		gap: 1rem;
		min-width: 0;
	}
</style>
