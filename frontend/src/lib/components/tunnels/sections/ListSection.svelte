<!-- Раздел без своих действий: таблица по имени и отказ чтения. Пустой и без отказа — не виден. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';

	interface Props {
		title: string;
		description: string;
		failed: string;
		columns: TunnelColumn[];
		/** Строки в порядке по имени: `asc` — направление. */
		rows: (asc: boolean) => TunnelRowView[];
		/** Отказ последнего чтения. */
		error: unknown;
		onretry: () => unknown;
		menu?: Snippet<[TunnelRowView, () => void]>;
	}

	let { title, description, failed, columns, rows, error, onretry, menu }: Props = $props();

	let asc = $state(true);
	const shown = $derived(rows(asc));
</script>

{#if shown.length > 0 || error}
	<TunnelSection {title} {description} count={error && shown.length === 0 ? undefined : shown.length}>
		{#if error}
			<LoadError title={failed} {error} {onretry} />
		{/if}
		{#if shown.length > 0}
			<TunnelTable
				{columns}
				rows={shown}
				nameSortKey="name"
				sortBy="name"
				sortAsc={asc}
				onsort={() => (asc = !asc)}
				{menu}
				ariaLabel={title}
			/>
		{/if}
	</TunnelSection>
{/if}
