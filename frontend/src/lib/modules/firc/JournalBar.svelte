<!-- Верх вида журнала: переключатель видов и справа отборы этого вида. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { switcher, children }: { switcher: Snippet; children?: Snippet } = $props();
</script>

<div class="bar">
	{@render switcher()}
	{#if children}<div class="filters">{@render children()}</div>{/if}
</div>

<style>
	.bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		margin-bottom: 12px;
	}

	.filters {
		display: flex;
		flex-wrap: wrap;
		gap: 10px;
	}

	/* Основа, а не ширина: `fullWidth` у полей сильнее её. */
	.filters > :global(*) {
		flex: 0 0 170px;
		min-width: 0;
	}

	@media (max-width: 760px) {
		.filters {
			width: 100%;
		}

		.filters > :global(*) {
			flex: 1 1 150px;
		}
	}
</style>
