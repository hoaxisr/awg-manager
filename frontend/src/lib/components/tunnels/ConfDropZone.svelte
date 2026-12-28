<!-- Содержимое, на которое можно бросить файл `.conf`: откроется создание туннеля с ним. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { handOver, readConfFile } from '$lib/utils/confFile';
	import { m } from '$lib/i18n';

	let { children }: { children: Snippet } = $props();

	/** `dragenter` и `dragleave` приходят и от вложенных элементов. */
	let depth = $state(0);

	const hasFile = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files');

	function over(e: DragEvent): void {
		if (hasFile(e)) e.preventDefault();
	}

	async function drop(e: DragEvent): Promise<void> {
		depth = 0;
		if (!hasFile(e)) return;
		e.preventDefault();
		const file = e.dataTransfer?.files[0];
		const conf = file && (await readConfFile(file));
		if (!conf) return;
		handOver(conf);
		void goto('/tunnels/new');
	}
</script>

<div
	class="zone"
	role="presentation"
	ondragenter={(e) => hasFile(e) && depth++}
	ondragleave={(e) => hasFile(e) && depth--}
	ondragover={over}
	ondrop={drop}
>
	{@render children()}
	{#if depth > 0}
		<div class="over">
			<b>{m.tunnels_drop_title()}</b>
			<span>{m.tunnels_drop_hint()}</span>
		</div>
	{/if}
</div>

<style>
	.zone {
		position: relative;
	}

	.over {
		position: absolute;
		inset: -8px;
		display: grid;
		place-content: center;
		gap: 4px;
		text-align: center;
		background: color-mix(in srgb, var(--color-bg-primary) 88%, transparent);
		border: 2px dashed var(--color-accent);
		border-radius: var(--radius);
	}

	.over b {
		font-size: 18px;
		font-weight: 500;
	}
</style>
