<!-- Плашка экрана: главное — первой строкой, пояснение и кнопки — ниже, ответ модуля дословно — под раскрытием. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import Plate from '$lib/components/ui/Plate.svelte';
	import RouterCommand from '$lib/components/ui/RouterCommand.svelte';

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
		{#if details}
			<details>
				<summary>{m.failure_details()}</summary>
				<code>{details}</code>
			</details>
		{/if}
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

	details {
		margin-top: 4px;
		font-size: 13px;
		color: var(--color-text-secondary);
	}

	summary {
		width: fit-content;
		cursor: pointer;
	}

	code {
		display: block;
		margin-top: 4px;
		/* Плашка бывает и в прилипающей полосе: ответ длиннее экрана закрыл бы его весь. */
		max-height: 30vh;
		overflow: auto;
		white-space: pre-wrap;
	}

	/* Телефон: кнопки плашки делят её ширину. */
	@media (max-width: 760px) {
		.kv-actions :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
