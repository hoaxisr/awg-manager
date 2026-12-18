<!-- «Обзор»: две независимые колонки как у роутера (на телефоне одна: левая, затем правая).
     Перетаскивание за ⋮⋮ — lib/dnd (как в firc): фишка у курсора, слот на месте вставки;
     бросок на карточку — до/после неё по половине высоты, на колонку ниже карточек — в её конец. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { dnd_state, draggable, droppable, type Edge } from '$lib/dnd';
	import { readTunnelMobileLayout, subscribeTunnelMobileLayout } from '$lib/constants/singboxLayout';
	import { overviewOrder, type OverviewCardId, type OverviewColumn } from './cardOrder';

	interface Props {
		/** Тело ячейки по id карточки. */
		card: Snippet<[OverviewCardId]>;
	}

	let { card }: Props = $props();

	const SCOPE = 'overview';

	let mobile = $state(readTunnelMobileLayout());
	$effect(() => subscribeTunnelMobileLayout((v) => (mobile = v)));

	// end — колонка, в конец которой ложится бросок ниже карточек; на телефоне — правая.
	const columns = $derived<{ ids: OverviewCardId[]; end: OverviewColumn }[]>(
		mobile
			? [{ ids: [...$overviewOrder.left, ...$overviewOrder.right], end: 'right' }]
			: [
					{ ids: $overviewOrder.left, end: 'left' },
					{ ids: $overviewOrder.right, end: 'right' },
				],
	);

	// Название для фишки берётся из заголовка карточки: его рендерит снипет страницы.
	function chip(id: OverviewCardId) {
		const title = document.querySelector(`[data-card-id="${id}"] .ov-title`)?.textContent?.trim();
		return { grip: true, parts: [title || id] };
	}

	function onDrop(source: unknown, target: unknown, edge: Edge): void {
		overviewOrder.drop(source as OverviewCardId, target as OverviewCardId | OverviewColumn, edge);
	}
</script>

<div class="ov-grid">
	{#each columns as col (col.end)}
		<div
			class="ov-col"
			class:ov-col-empty={col.ids.length === 0}
			class:ov-col-target={dnd_state.is_dragging && dnd_state.target === col.end}
			use:droppable={{ data: col.end, scope: SCOPE, inside: true }}
		>
			{#each col.ids as id (id)}
				<div
					class="ov-cell"
					data-card-id={id}
					role="listitem"
					use:draggable={{ data: id, scope: SCOPE, handle: '.ov-handle', chip: () => chip(id), onDrop }}
					use:droppable={{ data: id, scope: SCOPE, canDrop: (source) => source !== id }}
				>
					{@render card(id)}
				</div>
			{/each}
		</div>
	{/each}
</div>

<style>
	.ov-grid {
		display: flex;
		align-items: stretch;
		gap: 1rem;
	}
	.ov-col {
		display: flex;
		flex: 1 1 0;
		flex-direction: column;
		gap: 1rem;
		min-width: 0;
		/* Колонка — цель «в конец»: ниже карточек. Колонки тянутся до общей высоты, у короткой
		   зоной служит пустое место, у высокой — этот постоянный отступ. Во время перетаскивания
		   только подсветка (outline/фон), высота не меняется. */
		padding-bottom: 1rem;
		border-radius: var(--radius-md, 8px);
	}
	:global(html.awgm-dnd-dragging[data-awgm-dnd-scope='overview']) .ov-col-empty {
		outline: 1.5px dashed var(--color-border);
		outline-offset: -1.5px;
	}
	.ov-col-target {
		background: color-mix(in oklab, var(--color-accent) 5%, transparent);
	}
</style>
