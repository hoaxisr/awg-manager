<!-- Карточка «Обзора» как у роутера: заголовок прописными слева, ручка ⋮⋮ справа
     серым — тянется мышью, стрелки ↑/↓ на ней двигают карточку. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import IconButton from '$lib/components/ui/IconButton.svelte';
	import { m } from '$lib/i18n';
	import { overviewOrder, type OverviewCardId } from './cardOrder';

	interface Props {
		id: OverviewCardId;
		title: string;
		href?: string;
		children: Snippet;
	}

	let { id, title, href, children }: Props = $props();

	function onDragStart(e: DragEvent): void {
		e.dataTransfer?.setData('text/plain', id);
		if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
	}

	function onKeydown(e: KeyboardEvent): void {
		if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
		e.preventDefault();
		overviewOrder.move(id, e.key === 'ArrowUp' ? -1 : 1);
	}
</script>

<section class="ov-card">
	<header class="ov-head">
		<h2 class="ov-title">
			{#if href}<a {href}>{title}</a>{:else}{title}{/if}
		</h2>
		<span class="ov-handle" draggable="true" ondragstart={onDragStart} onkeydown={onKeydown} role="presentation">
			<IconButton ariaLabel={m.overview_card_move()} title={m.overview_card_move()}>⋮⋮</IconButton>
		</span>
	</header>
	<div class="ov-body">{@render children()}</div>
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
	.ov-title {
		flex: 1;
		margin: 0;
		font-size: 16px;
		font-weight: 700;
		text-transform: uppercase;
		letter-spacing: 1.2px;
		color: var(--color-text-primary);
	}
	.ov-title a {
		color: inherit;
		text-decoration: none;
	}
	.ov-title a:hover {
		text-decoration: underline;
	}
	.ov-handle {
		cursor: grab;
		color: var(--color-text-muted);
		letter-spacing: -0.2em;
		user-select: none;
	}
	.ov-handle :global(.icon-btn) {
		color: inherit;
	}
	.ov-body {
		flex: 1;
		padding: 0.5rem 1rem 1rem;
	}
</style>
