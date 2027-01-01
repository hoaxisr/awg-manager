<!-- Список серверов: `/servers/wireguard`. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { EmptyState, LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn } from '$lib/components/tunnels/table/types';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CreateDrawer from './CreateDrawer.svelte';
	import ForeignServers from './ForeignServers.svelte';
	import ListBar from './ListBar.svelte';
	import { serverRows } from './serverRows';
	import { ServerList } from './state.svelte';

	const store = new ServerList();
	let creating = $state(false);
	onMount(() => store.start());

	const list = $derived(store.read.data);
	const rows = $derived(serverRows(list ?? [], store.switches.busy, (row, on) => void store.toggle(row, on)));
	/** Хоть один неизвестен — «работают N» было бы выдумкой. */
	const summary = $derived.by(() => {
		const total = list?.length ?? 0;
		if (list?.some((s) => s.state === 'unknown')) return m.m_awgserver_summary_total({ total });
		return m.m_awgserver_summary({ total, running: list?.filter((s) => s.state === 'running').length ?? 0 });
	});
	const columns: TunnelColumn[] = $derived([
		{ id: 'state', label: m.m_awgserver_col_state() },
		{ id: 'text', key: 'clients', label: m.m_awgserver_col_clients() },
		// Адреса модуль пока не отдаёт: пустая колонка из прочерков не нужна.
		...(list?.some((s) => s.endpoint) ? [{ id: 'text' as const, key: 'endpoint', label: m.m_awgserver_endpoint() }] : []),
	]);
</script>

<PageContainer width="full">
	<PageHeader description={m.m_awgserver_desc()} />
	{#if store.read.error}
		<LoadError title={m.m_awgserver_load_failed()} error={store.read.error} onretry={() => store.read.reload()} />
	{/if}
	{#if list?.length === 0}
		<EmptyState title={m.m_awgserver_empty()} description={m.m_awgserver_empty_hint()}>
			{#snippet action()}
				<Button variant="primary" size="md" onclick={() => (creating = true)}>{m.m_awgserver_add_server()}</Button>
			{/snippet}
		</EmptyState>
	{:else if list}
		<ListBar {summary} add={m.m_awgserver_add_server()} onadd={() => (creating = true)} />
		<TunnelTable {columns} {rows} nameLabel={m.m_awgserver_col_server()} ariaLabel={m.m_awgserver_list()} />
	{/if}
	<ForeignServers />
	{#if creating}
		<CreateDrawer onclose={() => (creating = false)} />
	{/if}
</PageContainer>
