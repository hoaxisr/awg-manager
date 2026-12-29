<!-- Плашка экрана: главное — первой строкой, пояснение и кнопки — ниже, ответ модуля дословно — под раскрытием. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import Plate from '$lib/components/ui/Plate.svelte';
	import RouterCommand from '$lib/components/ui/RouterCommand.svelte';
	import Details from './Details.svelte';

	interface Props {
		tone?: 'info' | 'warn' | 'error';
		text?: string;
		/** Что выполнить на роутере: под пояснением. */
		command?: string;
		details?: string | null;
		/** Первая строка. */
		children: Snippet;
		actions?: Snippet;
	}

	let { tone = 'info', text = '', command, details = null, children, actions }: Props = $props();
</script>

<Plate {tone} role={tone === 'error' ? 'alert' : undefined} class="notice">
	<div class="body">
		<div>{@render children()}</div>
		{#if text}<p>{text}</p>{/if}
		{#if command}<RouterCommand {command} />{/if}
		<Details text={details} />
		{#if actions}<div class="kv-actions">{@render actions()}</div>{/if}
	</div>
</Plate>

<style>
	.body {
		line-height: 1.5;
		color: var(--color-text-primary);
	}

	p {
		margin: 2px 0 0;
		color: var(--color-text-secondary);
	}

	/* Телефон: кнопки плашки делят её ширину. */
	@media (max-width: 760px) {
		.kv-actions :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
