<!-- Плашка под строкой или разделом. Содержимое и его вид — у вызывающего. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		tone?: 'info' | 'warn' | 'error';
		/** `alert` — прочесть сразу, как появится. */
		role?: 'alert';
		/** Имя плашки у вызывающего. */
		class?: string;
		children: Snippet;
	}

	let { tone = 'info', role, class: name, children }: Props = $props();
</script>

<div class={['ui-plate', tone, name]} {role}>{@render children()}</div>

<style>
	.ui-plate {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		font-size: 14px;
		overflow-wrap: anywhere;
	}

	.ui-plate.warn {
		border-color: var(--ndwu-color-yellow-15);
		background: var(--ndwu-color-yellow-10);
	}

	.ui-plate.error {
		border-color: var(--ndwu-color-red-15);
		background: var(--ndwu-color-red-10);
	}
</style>
