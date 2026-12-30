<!-- Строки «подпись — значение»: на телефоне подпись — над значением, рядом с ней значение со ссылкой рвётся на три строки. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { children }: { children: Snippet } = $props();
</script>

<div class="rows">{@render children()}</div>

<style>
	@media (max-width: 760px) {
		.rows :global(.kv-row) {
			grid-template-columns: minmax(0, 1fr);
			gap: 2px;
			min-height: 0;
			margin-top: 12px;
		}
	}
</style>
