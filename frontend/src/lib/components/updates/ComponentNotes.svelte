<!-- «Что нового» в версии компонента: раскрывается под его строкой. -->
<script lang="ts">
	import { m } from '$lib/i18n';

	let { id, version, notes }: { id: string; version: string; notes: string[] } = $props();
</script>

<div class="news" {id}>
	<b>{m.components_news({ version })}</b>
	<ul>
		{#each notes as note, i (i)}<li>{note}</li>{/each}
	</ul>
</div>

<style>
	.news {
		padding: 12px 16px;
		border-radius: var(--radius);
		background: var(--color-bg-tertiary);
		overflow-wrap: anywhere;
	}

	b {
		font-weight: 500;
	}

	ul {
		margin: 6px 0 0;
		padding-left: 18px;
		list-style: disc;
	}

	li {
		margin: 2px 0;
	}
</style>
