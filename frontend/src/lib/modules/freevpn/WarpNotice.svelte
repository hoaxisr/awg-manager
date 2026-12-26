<!-- Плашка под состоянием подключения: главное — первой строкой, пояснение и действие — ниже. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		tone: 'warn' | 'error';
		text?: string;
		/** Прочесть сразу, как появится. */
		alert?: boolean;
		/** Первая строка. */
		children: Snippet;
		action?: Snippet;
	}

	let { tone, text = '', alert = false, children, action }: Props = $props();
</script>

<div class="notice" class:warn={tone === 'warn'} role={alert ? 'alert' : undefined}>
	<div>{@render children()}</div>
	{#if text}<p>{text}</p>{/if}
	{#if action}<div class="kv-actions">{@render action()}</div>{/if}
</div>

<style>
	.notice {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--ndwu-color-red-15);
		border-radius: var(--radius-sm);
		background: var(--ndwu-color-red-10);
		font-size: 14px;
		line-height: 1.5;
		overflow-wrap: anywhere;
	}
	.warn {
		border-color: var(--ndwu-color-yellow-15);
		background: var(--ndwu-color-yellow-10);
	}
	p {
		margin: 2px 0 0;
		color: var(--color-text-secondary);
	}
</style>
