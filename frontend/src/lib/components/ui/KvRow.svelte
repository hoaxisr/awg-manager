<!-- Строка «подпись — значение» раздела `kv-section`. Составное значение — детьми. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	let { label, value, children }: { label: string; value?: string; children?: Snippet } = $props();
</script>

<div class="kv-row">
	<span class="kv-label">{label}</span>
	<span class="kv-value">{#if children}{@render children()}{:else}{value}{/if}</span>
</div>
