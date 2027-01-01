<!-- Плашка под состоянием подключения: главное — первой строкой, пояснение и действие — ниже. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import Plate from '$lib/components/ui/Plate.svelte';

	interface Props {
		tone: 'info' | 'warn' | 'error';
		text?: string;
		/** Прочесть сразу, как появится. */
		alert?: boolean;
		/** Первая строка. */
		children: Snippet;
		action?: Snippet;
	}

	let { tone, text = '', alert = false, children, action }: Props = $props();
</script>

<Plate {tone} role={alert ? 'alert' : undefined} class="notice">
	<div class="body">
		<div>{@render children()}</div>
		{#if text}<p>{text}</p>{/if}
		{#if action}<div class="kv-actions">{@render action()}</div>{/if}
	</div>
</Plate>

<style>
	.body {
		line-height: 1.5;
	}
	p {
		margin: 2px 0 0;
		color: var(--color-text-secondary);
	}
</style>
