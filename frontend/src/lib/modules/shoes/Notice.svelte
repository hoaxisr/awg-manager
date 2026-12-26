<!-- Плашка экрана: главное — первой строкой, пояснение и кнопки — ниже, ответ модуля дословно — под раскрытием. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';

	interface Props {
		tone?: 'info' | 'warn' | 'error';
		text?: string;
		details?: string | null;
		/** Первая строка. */
		children: Snippet;
		actions?: Snippet;
	}

	let { tone = 'info', text = '', details = null, children, actions }: Props = $props();
</script>

<div class="notice" class:warn={tone === 'warn'} class:error={tone === 'error'} role={tone === 'error' ? 'alert' : undefined}>
	<div>{@render children()}</div>
	{#if text}<p>{text}</p>{/if}
	{#if details}
		<details>
			<summary>{m.failure_details()}</summary>
			<code>{details}</code>
		</details>
	{/if}
	{#if actions}<div class="kv-actions">{@render actions()}</div>{/if}
</div>

<style>
	.notice {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		font-size: 14px;
		line-height: 1.5;
		color: var(--color-text-primary);
		overflow-wrap: anywhere;
	}

	.warn {
		border-color: var(--ndwu-color-yellow-15);
		background: var(--ndwu-color-yellow-10);
	}

	.error {
		border-color: var(--ndwu-color-red-15);
		background: var(--ndwu-color-red-10);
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
