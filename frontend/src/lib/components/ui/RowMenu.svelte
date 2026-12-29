<script lang="ts">
	import type { Snippet } from 'svelte';
	import Button from './Button.svelte';

	interface Props {
		ariaLabel: string;
		/** Подпись кнопки; без неё кнопка — «⋮». */
		text?: string;
		/** Тело меню; получает close(), чтобы пункт закрыл меню до вызова действия. */
		menu: Snippet<[() => void]>;
	}

	let { ariaLabel, text, menu }: Props = $props();

	let open = $state(false);
	let rootEl = $state<HTMLDivElement | null>(null);

	function close(): void {
		open = false;
	}

	function toggle(): void {
		// stopPropagation не звать: клик по ⋮ другой строки обязан дойти до document
		// и закрыть это меню. Свои клики обработчик документа игнорирует (rootEl.contains).
		open = !open;
	}

	// Слушатели живут только пока меню открыто.
	$effect(() => {
		if (!open) return;

		function onClick(event: MouseEvent): void {
			if (!rootEl?.contains(event.target as Node)) close();
		}

		function onKeydown(event: KeyboardEvent): void {
			if (event.key === 'Escape') close();
		}

		document.addEventListener('click', onClick);
		document.addEventListener('keydown', onKeydown);
		return () => {
			document.removeEventListener('click', onClick);
			document.removeEventListener('keydown', onKeydown);
		};
	});
</script>

<div class="row-menu" bind:this={rootEl}>
	{#if text}
		<Button size="md" {ariaLabel} ariaHaspopup="menu" ariaExpanded={open} onclick={toggle}>{text} <span aria-hidden="true">▾</span></Button>
	{:else}
	<button
		type="button"
		class="row-menu-btn"
		aria-label={ariaLabel}
		aria-haspopup="menu"
		aria-expanded={open}
		onclick={toggle}
	>
		<svg viewBox="0 0 16 16" width="16" height="16" fill="currentColor" aria-hidden="true">
			<circle cx="8" cy="3" r="1.4" />
			<circle cx="8" cy="8" r="1.4" />
			<circle cx="8" cy="13" r="1.4" />
		</svg>
	</button>
	{/if}

	{#if open}
		<div class="row-menu-list" role="menu">
			{@render menu(close)}
		</div>
	{/if}
</div>

<style>
	.row-menu {
		position: relative;
		display: inline-block;
	}

	.row-menu-list {
		position: absolute;
		top: calc(100% + 4px);
		right: 0;
		z-index: var(--dropdown-menu-z-index, 10);
		min-width: var(--dropdown-menu-min-width, 210px);
		padding: 4px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		box-shadow: var(--dropdown-menu-shadow, 0 8px 24px rgba(0, 0, 0, 0.2));
	}
</style>
