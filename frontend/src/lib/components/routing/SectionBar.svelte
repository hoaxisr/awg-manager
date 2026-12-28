<!-- Верх закладки: пояснение, поиск и кнопки «Добавить …», главная — последней. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { text, children }: { text: string; children?: Snippet } = $props();
</script>

<div class="bar">
	<p class="kv-desc">{text}</p>
	{#if children}<div class="buttons" data-add>{@render children()}</div>{/if}
</div>

<style>
	.bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		margin-bottom: 12px;
	}

	.kv-desc {
		margin: 0;
	}

	.buttons {
		display: flex;
		flex: none;
		align-items: center;
		gap: 10px;
	}

	@media (max-width: 760px) {
		.bar {
			flex-direction: column;
			align-items: stretch;
		}

		.buttons {
			flex-wrap: wrap;
		}

		.buttons > :global(*) {
			flex: 1 1 auto;
		}
	}
</style>
