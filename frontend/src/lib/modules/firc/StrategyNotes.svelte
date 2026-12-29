<!-- Что в способе будет сыграно не так, как вставлено. -->
<script lang="ts">
	import type { StrategyNote } from './desyncTypes';
	import { noteText } from './strategyNotes';

	let { notes = [] }: { notes?: StrategyNote[] } = $props();
</script>

{#each notes as note, i (i)}<small>{noteText(note)}</small>{/each}

<style>
	small {
		display: block;
		font-size: 13px;
		color: var(--color-warning);
	}
</style>
