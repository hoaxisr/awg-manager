<!-- Адрес: переносится по точкам и перед путём. -->
<script lang="ts">
	let { text }: { text: string } = $props();
</script>

<span>{#each text.split(/(?<=\.)|(?=\/)/) as piece, i (i)}{#if i}<wbr />{/if}{piece}{/each}</span>

<style>
	span {
		overflow-wrap: anywhere;
	}
</style>
