<!-- Список строк карточки «Обзора»: ширина — для переносов строки. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { children }: { children: Snippet } = $props();
</script>

<ul>{@render children()}</ul>

<style>
	ul {
		container-type: inline-size;
		list-style: none;
		margin: 0;
		padding: 0;
	}
</style>
