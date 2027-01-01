<!-- «Соединения»: снимок при открытии и по «Обновить», дальше — запросы к нему. -->
<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { EmptyState, LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, SegmentedControl } from '$lib/components/ui';
	import Pager from '$lib/components/ui/Pager.svelte';
	import { locale, m } from '$lib/i18n';
	import { NO_FILTER, type Row } from '$lib/modules/connections/api';
	import ConnDrawer from '$lib/modules/connections/ConnDrawer.svelte';
	import ConnTable from '$lib/modules/connections/ConnTable.svelte';
	import Filters from '$lib/modules/connections/Filters.svelte';
	import GroupList from '$lib/modules/connections/GroupList.svelte';
	import { Connections, PAGE, type View } from '$lib/modules/connections/state.svelte';
	import Summary from '$lib/modules/connections/Summary.svelte';
	import { missingParts, routeLabel } from '$lib/modules/connections/view';
	import { modules } from '$lib/stores/modules';
	import { formatTime } from '$lib/utils/format';

	const store = new Connections();
	onMount(() => void store.refresh());
	onDestroy(() => store.leave());

	let opened = $state.raw<Row | null>(null);

	const snap = $derived(store.snap);
	const shown = $derived(store.shown);
	const routes = $derived(new Map(snap?.routes.map((r) => [r.key, routeLabel(r)])));
	const missing = $derived(missingParts(snap?.missing ?? [], ($modules.data ?? []).some((x) => x.name === 'firc')));
	const views = $derived<{ value: View; label: string }[]>([
		{ value: 'list', label: m.m_connections_view_list() },
		{ value: 'client', label: m.m_connections_view_client() },
		{ value: 'dst', label: m.m_connections_view_dst() },
	]);
	const n = (x: number) => x.toLocaleString(locale.current);
	const counted = $derived.by(() => {
		if (!shown || shown.total === 0) return '';
		if (shown.view === 'list') return m.m_connections_shown({ shown: n(shown.rows.length), total: n(shown.total) });
		return shown.view === 'client'
			? m.m_connections_devices({ total: n(shown.total) })
			: m.m_connections_hosts({ total: n(shown.total) });
	});

	async function kill(row: Row) {
		if (await store.kill(row)) opened = null;
	}
</script>

{#snippet table(rows: Row[], sorting?: boolean)}
	<ConnTable
		{rows}
		{routes}
		busy={store.busy}
		sorting={sorting ? { sort: store.sort, desc: store.desc, onsort: (key) => store.setSort(key) } : undefined}
		onopen={(row) => (opened = row)}
		onkill={kill}
	/>
{/snippet}

<PageContainer width="full">
	<PageHeader description={m.m_connections_desc()}>
		{#snippet actions()}
			{#if snap}<span class="taken">{m.m_connections_taken({ time: formatTime(new Date(snap.at * 1000).toISOString()) })}</span>{/if}
			<Button size="md" loading={store.taking} onclick={() => store.refresh()}>{m.common_refresh()}</Button>
		{/snippet}
	</PageHeader>

	{#if store.error}
		<LoadError title={m.m_connections_load_failed()} error={store.error} onretry={() => store.refresh()} />
	{:else if !snap}
		<LoadingSpinner />
	{/if}

	{#if snap}
		{#if missing.length}
			<Notice>
				{m.m_connections_missing({ what: missing.join(', ') })}
				<Button variant="link" onclick={() => store.refresh()}>{m.common_refresh()}</Button>
			</Notice>
		{/if}
		{#if snap.truncated}<Notice>{m.m_connections_truncated({ limit: n(32768) })}</Notice>{/if}

		{#if snap.total === 0}
			<EmptyState title={m.m_connections_none()} description={m.m_connections_none_hint()} />
		{:else}
			<div class="summary">
				<Summary {snap} selected={store.filter.route} onroute={(route) => store.setFilter({ route })} />
			</div>
			<Filters filter={store.filter} {snap} clientName={store.clientName} onchange={(patch) => store.setFilter(patch)} />
			<div class="bar">
				<SegmentedControl ariaLabel={m.m_connections_view()} value={store.view} options={views} onchange={(v) => store.setView(v)} />
				<span class="kv-muted" aria-live="polite">{counted}</span>
			</div>

			{#if !shown}
				{#if !store.error}<LoadingSpinner />{/if}
			{:else if shown.total === 0}
				<EmptyState title={m.m_connections_not_found()} description={m.m_connections_not_found_hint({ count: snap.total, n: n(snap.total) })}>
					{#snippet action()}
						<Button variant="link" onclick={() => store.setFilter(NO_FILTER)}>{m.m_connections_reset_filter()}</Button>
					{/snippet}
				</EmptyState>
			{:else}
				{#if shown.view === 'list'}
					{@render table(shown.rows, true)}
				{:else}
					<GroupList
						groups={shown.groups}
						open={shown.open}
						busy={store.busy}
						ontoggle={(key) => store.toggle(key)}
						onmore={(key) => store.more(key)}
						rows={table}
					/>
				{/if}
				<Pager offset={shown.offset} limit={PAGE} total={shown.total} onchange={(offset) => store.page(offset)} />
			{/if}
		{/if}
	{/if}

	{#if opened}
		{@const row = opened}
		<ConnDrawer
			{row}
			route={snap?.routes.find((r) => r.key === row.route)}
			busy={store.busy}
			onclose={() => (opened = null)}
			onkill={() => kill(row)}
			onclient={() => {
				// `row` читает `opened`: сперва отбор, потом закрыть.
				store.onlyClient(row);
				opened = null;
			}}
		/>
	{/if}
</PageContainer>

<style>
	.taken {
		align-self: center;
		font-size: 14px;
		color: var(--color-text-muted);
	}

	.summary {
		margin-top: 14px;
	}

	.bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		flex-wrap: wrap;
		gap: 8px 12px;
		margin-top: 16px;
		font-size: 14px;
	}
</style>
