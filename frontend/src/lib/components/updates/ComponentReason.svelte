<!-- Причина словами ядра и хвост вывода компонента. -->
<script lang="ts">
	import type { ModuleRow } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { isBroken, sentence } from './view';

	interface Props {
		row: ModuleRow;
		/** Строка состояния: ту же причину дважды не пишем. */
		status: string;
		/** Вывод — под раскрытием. */
		fold?: boolean;
	}

	let { row, status, fold = false }: Props = $props();

	const reason = $derived(row.reason && sentence(row.reason));
</script>

{#if reason && isBroken(row)}
	<!-- Ядро начинает причину теми же словами. -->
	<details class="reason"><summary>{m.failure_details()}</summary>{reason}</details>
{:else if reason && reason !== status}
	<p class="reason">{reason}</p>
{/if}
{#if row.stderrTail?.length}
	{#if fold}
		<details class="output">
			<summary>{m.components_output_tail()}</summary>
			<pre class="tail">{row.stderrTail.join('\n')}</pre>
		</details>
	{:else}
		<p class="kv-muted">{m.components_output_tail()}</p>
		<pre class="tail">{row.stderrTail.join('\n')}</pre>
	{/if}
{/if}

<style>
	.reason {
		margin: 8px 0 0;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}

	summary {
		cursor: pointer;
	}

	.output {
		margin-top: 12px;
		font-size: 13px;
		color: var(--color-text-secondary);
	}

	.output summary {
		margin-bottom: 6px;
	}

	.kv-muted {
		margin: 16px 0 4px;
	}

	.tail {
		margin: 0;
		padding: 10px 12px;
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		font-family: var(--font-mono);
		font-size: 12px;
		line-height: 1.5;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
</style>
