<!-- «Обзор»: две независимые колонки как у роутера (на телефоне одна: левая, затем правая).
     Перетаскивание за ручку — lib/dnd (как в firc): фишка у курсора, слот на месте вставки;
     бросок на карточку — до/после неё по половине высоты, на колонку ниже карточек — в её конец. -->
<script lang="ts">
	import { setContext, type Snippet } from 'svelte';
	import { dnd_state, draggable, droppable, type Edge } from '$lib/dnd';
	import { phoneQuery } from '$lib/utils/phone';
	import { GRID_IDS, overviewOrder, shown, type OverviewCardId, type OverviewColumn } from './cardOrder';

	interface Props {
		/** Присутствующие карточки, в порядке появления новых. */
		ids: OverviewCardId[];
		/** Тело ячейки по id карточки. */
		card: Snippet<[OverviewCardId]>;
	}

	let { ids, card }: Props = $props();

	setContext(GRID_IDS, () => ids);

	const SCOPE = 'overview';

	const phone = phoneQuery();
	const view = $derived(shown($overviewOrder, ids));

	// end — колонка, в конец которой ложится бросок ниже карточек; на телефоне — правая.
	const columns = $derived<{ ids: OverviewCardId[]; end: OverviewColumn }[]>(
		phone.current
			? [{ ids: [...view.left, ...view.right], end: 'right' }]
			: [
					{ ids: view.left, end: 'left' },
					{ ids: view.right, end: 'right' },
				],
	);

	// Название для фишки берётся из заголовка карточки: его рендерит снипет страницы.
	function chip(id: OverviewCardId) {
		const title = document.querySelector(`[data-card-id="${id}"] .ov-title`)?.textContent?.trim();
		return { grip: true, parts: [title || id] };
	}

	function onDrop(source: unknown, target: unknown, edge: Edge): void {
		overviewOrder.drop(source as OverviewCardId, target as OverviewCardId | OverviewColumn, edge, ids);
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
		border-radius: var(--radius-sm);
	}
	:global(html.awgm-dnd-dragging[data-awgm-dnd-scope='overview']) .ov-col-empty {
		outline: 1.5px dashed var(--color-border);
		outline-offset: -1.5px;
	}
	.ov-col-target {
		background: color-mix(in oklab, var(--color-accent) 5%, transparent);
	}
</style>
