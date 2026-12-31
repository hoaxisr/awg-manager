<!-- Область, на которую можно бросить файл: пока он над ней — слой с подсказкой. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** `false` — файл не принимается и слой не показывается. */
		enabled?: boolean;
		ondropfile: (file: File) => void;
		title: string;
		hint?: string;
		/** Имя области для диктора. */
		label?: string;
		/** Файл мимо области браузер открыл бы вместо панели: пока область на экране, окно этого не даёт. */
		guard?: boolean;
		element?: HTMLElement;
		children: Snippet;
	}

	let { enabled = true, ondropfile, title, hint, label, guard = false, element = $bindable(), children }: Props = $props();

	/** `dragenter` и `dragleave` приходят и от вложенных элементов. */
	let depth = $state(0);

	$effect(() => {
		if (!enabled) depth = 0;
	});

	const hasFiles = (e: DragEvent) =>
		Boolean(e.dataTransfer?.types?.includes('Files') || (e.dataTransfer?.files?.length ?? 0) > 0);

	function enter(e: DragEvent): void {
		if (enabled && hasFiles(e)) depth++;
	}

	function leave(e: DragEvent): void {
		if (hasFiles(e)) depth = Math.max(0, depth - 1);
	}

	function over(e: DragEvent): void {
		if (enabled && hasFiles(e)) e.preventDefault();
	}

	function stray(e: DragEvent): void {
		// Своя область уже ответила.
		if (!guard || e.defaultPrevented || !hasFiles(e)) return;
		e.preventDefault();
		if (e.type === 'dragover' && e.dataTransfer) e.dataTransfer.dropEffect = 'none';
	}

	function drop(e: DragEvent): void {
		depth = 0;
		if (!enabled || !hasFiles(e)) return;
		e.preventDefault();
		const file = e.dataTransfer?.files?.[0];
		if (file) ondropfile(file);
	}
</script>

<svelte:window ondragover={stray} ondrop={stray} />

<div
	class="drop-zone"
	role={label ? 'region' : 'presentation'}
	aria-label={label}
	bind:this={element}
	ondragenter={enter}
	ondragleave={leave}
	ondragover={over}
	ondrop={drop}
>
	{@render children()}
	{#if depth > 0 && enabled}
		<div class="drop-overlay" aria-hidden="true">
			<b>{title}</b>
			{#if hint}<span>{hint}</span>{/if}
		</div>
	{/if}
</div>

<style>
	.drop-zone {
		position: relative;
	}

	.drop-overlay {
		position: absolute;
		inset: -8px;
		/* Подпись поля ссылки сама поднята над соседями. */
		z-index: 2;
		display: grid;
		place-content: center;
		gap: 4px;
		padding: 16px;
		text-align: center;
		background: color-mix(in srgb, var(--color-bg-primary) 96%, transparent);
		border: 2px dashed var(--color-accent);
		border-radius: var(--radius);
		pointer-events: none;
	}

	.drop-overlay b {
		font-size: 16px;
		font-weight: 500;
		color: var(--color-text-primary);
	}

	.drop-overlay span {
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
