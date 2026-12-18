<!-- Карточка «Обзора» как у роутера: заголовок прописными слева, ручка ⋮⋮ справа
     серым — тянется указателем (lib/dnd в OverviewGrid), стрелки на ней двигают карточку:
     ↑/↓ — в своей колонке (на телефоне — по общему списку), ←/→ — в соседнюю. -->
<script lang="ts">
	import { tick, type Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { readTunnelMobileLayout } from '$lib/constants/singboxLayout';
	import { overviewOrder, type OverviewCardId } from './cardOrder';

	interface Props {
		id: OverviewCardId;
		title: string;
		href?: string;
		children: Snippet;
	}

	let { id, title, href, children }: Props = $props();

	const KEYS = { ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right' } as const;

	async function onKeydown(e: KeyboardEvent): Promise<void> {
		if (!(e.key in KEYS)) return;
		e.preventDefault();
		overviewOrder.move(id, KEYS[e.key as keyof typeof KEYS], readTunnelMobileLayout());
		// keyed each переставляет/пересоздаёт узел и фокус теряется — вернуть на ручку этой карточки.
		await tick();
		document.querySelector<HTMLElement>(`[data-card-id="${id}"] .ov-handle`)?.focus();
	}
</script>

<section class="ov-card">
	<header class="ov-head">
		<h2 class="ov-title">
			{#if href}<a {href}>{title}</a>{:else}{title}{/if}
		</h2>
		<span
			class="ov-handle"
			role="button"
			tabindex="0"
			aria-label={m.overview_card_move()}
			aria-keyshortcuts="ArrowUp ArrowDown ArrowLeft ArrowRight"
			title={m.overview_card_move_hint()}
			onkeydown={onKeydown}>⋮⋮</span
		>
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
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border-radius: 6px;
		cursor: grab;
		/* Иначе на телефоне палец прокручивает страницу и браузер шлёт pointercancel. */
		touch-action: none;
		color: var(--ndwu-color-gray-40);
		letter-spacing: -0.2em;
		user-select: none;
		transition: background var(--t-fast) ease, color var(--t-fast) ease;
	}
	.ov-handle:hover {
		background: var(--ndwu-color-brand-5);
		color: var(--ndwu-color-gray-80);
	}
	.ov-handle:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}
	.ov-body {
		flex: 1;
		padding: 0.5rem 1rem 1rem;
	}
</style>
