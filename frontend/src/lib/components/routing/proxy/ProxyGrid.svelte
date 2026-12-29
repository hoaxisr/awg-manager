<!-- Сетка карточек прокси: две колонки, узко — одна; по ширине самой сетки. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { children }: { children: Snippet } = $props();
</script>

<div class="wrap">
	<div class="grid">{@render children()}</div>
</div>

<style>
	.wrap {
		container: proxy-grid / inline-size;
	}

	.grid {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 12px;
	}

	@container proxy-grid (max-width: 720px) {
		.grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
