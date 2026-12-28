<!-- Таблица страницы: одна раскладка ячеек на все разделы. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** Заголовки столбцов; столбец действия — пустой. */
		columns: string[];
		children: Snippet;
	}

	let { columns, children }: Props = $props();
</script>

<table class="kv-table access">
	<thead>
		<tr>
			{#each columns as title, i (i)}<th>{title}</th>{/each}
		</tr>
	</thead>
	<tbody>{@render children()}</tbody>
</table>

<style>
	.access :global(td) {
		vertical-align: top;
	}

	.access :global(.action) {
		text-align: right;
		white-space: nowrap;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		.access :global(tbody tr) {
			grid-template-columns: minmax(0, 1fr);
		}

		.access :global(.action) {
			text-align: left;
		}

		.access :global(td:empty) {
			display: none;
		}
	}
</style>
