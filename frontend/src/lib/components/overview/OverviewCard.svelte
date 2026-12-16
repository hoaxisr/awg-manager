<!-- Карточка «Обзора»: заголовок прописными — ссылка на раздел, ручка ⋮⋮ для
     перетаскивания и меню с «Выше / Ниже / Вернуть по умолчанию». -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import DropdownMenu from '$lib/components/ui/DropdownMenu.svelte';
	import { m } from '$lib/i18n';
	import { overviewOrder, type OverviewCardId } from './cardOrder';

	interface Props {
		id: OverviewCardId;
		title: string;
		href: string;
		children: Snippet;
		actions?: Snippet;
	}

	let { id, title, href, children, actions }: Props = $props();

	function onDragStart(e: DragEvent): void {
		e.dataTransfer?.setData('text/plain', id);
		if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
	}
</script>

<section class="ov-card">
	<header class="ov-head">
		<span class="ov-handle" draggable="true" ondragstart={onDragStart} role="img" aria-label={m.overview_card_drag()} title={m.overview_card_drag()}>⋮⋮</span>
		<a class="ov-title" {href}>{title}</a>
		<div class="ov-menu">
			<DropdownMenu label={m.overview_card_menu()} variant="ghost">
				{#snippet menu(close)}
					<button type="button" role="menuitem" class="ov-item" onclick={() => { close(); overviewOrder.move(id, -1); }}>{m.overview_card_up()}</button>
					<button type="button" role="menuitem" class="ov-item" onclick={() => { close(); overviewOrder.move(id, 1); }}>{m.overview_card_down()}</button>
					<button type="button" role="menuitem" class="ov-item" onclick={() => { close(); overviewOrder.reset(); }}>{m.overview_card_reset()}</button>
				{/snippet}
			</DropdownMenu>
		</div>
	</header>
	<div class="ov-body">{@render children()}</div>
	{#if actions}<footer class="ov-actions">{@render actions()}</footer>{/if}
</section>

<style>
	/* ndw: карточка — gray-0 на сером фоне страницы, радиус 8, без тени */
	.ov-card {
		display: flex;
		flex-direction: column;
		height: 100%;
		background: var(--color-bg-secondary);
		border-radius: var(--radius-md, 8px);
		color: var(--color-text-primary);
	}
	.ov-head {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		padding: 1rem 1rem 0.5rem;
	}
	.ov-handle {
		cursor: grab;
		color: var(--color-text-muted);
		letter-spacing: -0.2em;
		user-select: none;
	}
	.ov-title {
		flex: 1;
		font-size: 0.75rem;
		font-weight: 500;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--color-accent);
		text-decoration: none;
	}
	.ov-title:hover {
		text-decoration: underline;
	}
	.ov-body {
		flex: 1;
		padding: 0.5rem 1rem 1rem;
	}
	.ov-actions {
		display: flex;
		gap: 0.5rem;
		padding: 0 1rem 1rem;
	}
	.ov-menu :global(.dropdown-wrapper) {
		width: auto;
	}
	.ov-item {
		display: block;
		width: 100%;
		padding: 0.5rem 0.75rem;
		border: 0;
		border-radius: 4px;
		background: none;
		color: var(--color-text-primary);
		font: inherit;
		text-align: left;
		cursor: pointer;
	}
	.ov-item:hover {
		background: var(--color-bg-hover, var(--color-bg-tertiary));
	}
</style>
