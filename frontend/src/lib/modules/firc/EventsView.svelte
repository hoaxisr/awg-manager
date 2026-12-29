<!-- «События» службы и туннелей или «Каждый запрос» DNS. -->
<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import LogTable from '$lib/components/journal/LogTable.svelte';
	import { pickRows } from '$lib/components/journal/logRows';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Dropdown, Input } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import type { EventsStore } from './events.svelte';
	import type { Hosts, Tunnel } from './groupTypes';
	import { logRows, queryRows } from './journalRows';
	import JournalBar from './JournalBar.svelte';

	interface Props {
		switcher: Snippet;
		store: EventsStore;
		queries: boolean;
		tunnels: Tunnel[];
		hosts: Hosts;
	}

	let { switcher, store, queries, tunnels, hosts }: Props = $props();

	$effect(() => untrack(() => store.start()));

	let query = $state('');
	let source = $state('');
	/** Отладочные строки по умолчанию скрыты. */
	let rank = $state('1');

	const rows = $derived(queries ? queryRows(store.events, hosts) : logRows(store.events, tunnels));
	const found = $derived(pickRows(rows, { query, source, rank: queries ? 0 : Number(rank) }));
	const sources = $derived(
		[...new Map(rows.map((r) => [r.source, r.sourceLabel]))]
			.filter(([value]) => value)
			.sort((a, b) => a[1].localeCompare(b[1]))
			.map(([value, label]) => ({ value, label })),
	);
	const sourceAll = $derived(queries ? m.m_firc_jr_all_devices() : m.m_firc_jr_all_sources());
	const levels = [
		{ value: '0', label: m.m_firc_jr_level_debug() },
		{ value: '1', label: m.logs_level_all() },
		{ value: '2', label: m.logs_level_warn() },
		{ value: '3', label: m.logs_level_error() },
	];
</script>

{#snippet filters()}
	<Dropdown
		ariaLabel={queries ? m.m_firc_jr_device() : m.logs_source()}
		bind:value={source}
		options={[{ value: '', label: sourceAll }, ...sources]}
		fullWidth
	/>
	{#if !queries}
		<Dropdown ariaLabel={m.logs_level()} bind:value={rank} options={levels} fullWidth />
	{/if}
	<Input type="search" ariaLabel={m.logs_search()} placeholder={queries ? m.m_firc_jr_find_query() : m.m_firc_jr_find_event()} bind:value={query} fullWidth />
{/snippet}

<JournalBar {switcher} children={store.read ? filters : undefined} />
{#if store.error}
	<LoadError title={m.logs_load_error()} error={store.error} onretry={store.load} />
{/if}
{#if !store.read}
	{#if !store.error}<LoadingSpinner />{/if}
{:else}
	{#if found.length}
		<LogTable rows={found} dots />
	{:else}
		<Plate>{rows.length ? m.logs_not_found() : m.logs_empty()}</Plate>
	{/if}
{/if}
