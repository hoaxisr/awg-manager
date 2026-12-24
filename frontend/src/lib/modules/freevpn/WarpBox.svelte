<!-- Серая плашка состояния WARP: содержимое по центру. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		children: Snippet;
	}

	let { children }: Props = $props();
</script>

<div class="kv-plate warp-box">{@render children()}</div>

<style>
	.warp-box {
		position: relative;
		align-items: center;
		gap: 14px;
		padding: 26px 20px;
		border: 1px solid var(--color-border);
		text-align: center;
	}
</style>
