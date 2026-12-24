<!-- Таблица раздела экрана: заголовки столбцов, мелкие строки под значением и кнопка «Добавить …» под ней. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** На телефоне заголовков нет: подпись ячейки для скринридера — `<span class="phone">`. */
		columns: string[];
		/** Строк нет — нет и таблицы. */
		empty?: boolean;
		/** Строки. Мелко под значением — `<small>`, отказ — `<small class="bad">`, предупреждение — `<small class="warned">`. */
		children: Snippet;
		actions?: Snippet;
	}

	let { columns, empty = false, children, actions }: Props = $props();
</script>

{#if !empty}
	<table class="kv-table">
		<thead>
			<tr>
				{#each columns as column, i (i)}<th>{column}</th>{/each}
			</tr>
		</thead>
		<tbody>{@render children()}</tbody>
	</table>
{/if}
{#if actions}
	<div class="kv-actions">{@render actions()}</div>
{/if}

<style>
	.kv-table :global(td) {
		overflow-wrap: anywhere;
	}

	.kv-table :global(small) {
		display: block;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.kv-table :global(small.bad) {
		color: var(--color-error);
	}

	.kv-table :global(small.warned) {
		color: var(--color-warning);
	}

	.kv-table :global(.phone) {
		display: none;
	}

	.kv-actions {
		margin-top: 20px;
	}

	@media (min-width: 761px) {
		.kv-table :global(td.main) {
			width: 42%;
		}
	}

	@media (max-width: 760px) {
		.kv-table > tbody > :global(tr) {
			padding: 12px 0;
		}

		.kv-table :global(.phone) {
			display: block;
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
		}

		.kv-actions :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
