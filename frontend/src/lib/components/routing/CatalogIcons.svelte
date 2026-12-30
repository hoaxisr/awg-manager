<!-- Найденное в каталоге значков; список имён скачивается, когда ищут впервые. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadingSpinner } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { catalogLabel } from '$lib/components/ui/iconCatalog';
	import { m } from '$lib/i18n';
	import { findInRegistry, loadRegistry } from './iconRegistry';
	import IconTiles from './IconTiles.svelte';

	interface Props {
		search: string;
		value: string | undefined;
		onchange: (name: string) => void;
	}

	let { search, value, onchange }: Props = $props();

	/** Каждая плитка — картинка из интернета: показываем понемногу. */
	const PAGE = 36;

	let names = $state.raw<string[] | null>(null);
	let failed = $state(false);
	const found = $derived(names ? findInRegistry(names, search) : []);
	/** Новый поиск — снова с первой страницы. */
	let limit = $derived.by(() => {
		void search;
		return PAGE;
	});

	async function load() {
		failed = false;
		try {
			names = await loadRegistry();
		} catch {
			failed = true;
		}
	}
	onMount(load);
</script>

<IconTiles
	title={m.icons_catalog()}
	icons={found.slice(0, limit).map((id) => ({ id, name: catalogLabel(id) }))}
	{value}
	{onchange}
>
	<div class="more">
		{#if failed}
			<p role="status">{m.icons_catalog_failed()}</p>
			<Button size="sm" onclick={load}>{m.common_retry()}</Button>
		{:else if !names}
			<LoadingSpinner />
		{:else if !found.length}
			<p role="status">{m.common_nothing_found()}</p>
		{:else}
			{#if found.length > limit}
				<Button size="sm" onclick={() => (limit += PAGE)}>{m.common_show_more()}</Button>
			{/if}
			<p>{m.icons_catalog_hint()}</p>
		{/if}
	</div>
</IconTiles>

<style>
	.more {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
		margin-top: 8px;
	}

	p {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-secondary);
	}
</style>
