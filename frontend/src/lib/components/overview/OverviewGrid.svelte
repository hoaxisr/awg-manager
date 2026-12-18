<!-- «Обзор»: две независимые колонки как у роутера (на телефоне одна: левая, затем правая).
     Перетаскивание за ⋮⋮ — lib/dnd (как в firc): фишка у курсора, слот на месте вставки;
     бросок на карточку — до/после неё по половине высоты, на хвост колонки — в её конец. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { draggable, droppable, type Edge } from '$lib/dnd';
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

	// tail — колонка, в конец которой ложится бросок на хвост; на телефоне хвост один, после правой.
	const columns = $derived<{ ids: OverviewCardId[]; tail: OverviewColumn }[]>(
		mobile
			? [{ ids: [...$overviewOrder.left, ...$overviewOrder.right], tail: 'right' }]
			: [
					{ ids: $overviewOrder.left, tail: 'left' },
					{ ids: $overviewOrder.right, tail: 'right' },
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
	{#each columns as col (col.tail)}
		<div class="ov-col" class:ov-col-empty={col.ids.length === 0}>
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
			<div class="ov-tail" aria-hidden="true" use:droppable={{ data: col.tail, scope: SCOPE, edge: 'before' }}></div>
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
	}
	/* Хвост колонки — цель «в конец». Виден только во время перетаскивания карточки «Обзора»:
	   иначе добавлял бы gap под последней карточкой. Растягивается на пустое место колонки. */
	.ov-tail {
		display: none;
	}
	:global(html.awgm-dnd-dragging[data-awgm-dnd-scope='overview']) .ov-tail {
		display: block;
		flex: 1 0 3rem;
	}
	:global(html.awgm-dnd-dragging[data-awgm-dnd-scope='overview']) .ov-col-empty .ov-tail {
		flex-basis: 120px;
		border: 1.5px dashed var(--color-border);
		border-radius: var(--radius-md, 8px);
	}
</style>
