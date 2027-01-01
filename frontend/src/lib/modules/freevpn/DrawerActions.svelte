<!-- Подвал шторки: кнопки слева, главная первой; на телефоне во всю ширину. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { children }: { children: Snippet } = $props();
</script>

<div class="kv-actions actions">
	{@render children()}
</div>

<style>
	/* Подвал шторки прижимает кнопки вправо, а здесь они слева. */
	.actions {
		flex: 1;
		margin-top: 0;
	}
</style>
