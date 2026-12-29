<!-- Значки внахлёст; ширина — на три, чтобы названия строк стояли вровень, а с `fit` — по значкам. -->
<script lang="ts">
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';

	let { names, fit = false }: { names: string[]; fit?: boolean } = $props();
</script>

<span class="stack" class:fit>{#each names as name (name)}<EntityIcon {name} />{/each}</span>

<style>
	.stack {
		display: inline-flex;
		flex: none;
		width: 64px;
	}

	.stack > :global(* + *) {
		margin-left: -16px;
	}

	@media (max-width: 760px) {
		.stack {
			width: 48px;
		}

		.stack > :global(* + *) {
			margin-left: -24px;
		}
	}

	.stack.fit {
		width: auto;
	}
</style>
