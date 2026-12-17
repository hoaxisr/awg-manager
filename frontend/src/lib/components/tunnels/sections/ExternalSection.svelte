<script lang="ts">
	import { m } from '$lib/i18n';
	import { RowMenuItem } from '$lib/components/ui';
	import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
	import type { ExternalTunnel } from '$lib/types';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import { externalRows, type AwgRowView, type ExternalRowHandlers } from './awgRows';

	interface Props {
		list: ExternalTunnel[];
		handlers: ExternalRowHandlers & { handleAwgSortChange(key: AwgTunnelSortKey): void };
		view: AwgRowView;
	}

	let { list, handlers, view }: Props = $props();

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'server', label: m.tunnels_col_server(), sortKey: 'endpoint' },
		{ id: 'state', label: m.tunnels_col_state(), sortKey: 'status' },
	];

	const rows = $derived(externalRows(list, handlers, view));
	const byName = $derived(new Map(list.map((t) => [t.interfaceName, t])));
</script>

<!-- Условия пунктов — как у кнопок прежней строки/ExternalTunnelCard: принять
     можно только AWG без отметки «сторонний»; удалить — то, что сервер
     разрешил (removable), и не отмеченное «сторонним». -->
{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byName.get(row.key)}
	{#if t}
		{#if t.isAWG && !t.foreign}
			<RowMenuItem {close} title={m.tunnels_awg_adopt_title({ name: t.interfaceName })} onclick={() => handlers.handleAdoptClick(t.interfaceName)}>
				{m.tunnels_external_adopt()}
			</RowMenuItem>
		{/if}
		{#if t.foreign}
			<RowMenuItem {close} title={m.tunnels_external_unmark_title({ name: t.interfaceName })} onclick={() => void handlers.handleForeignUnmark(t.interfaceName)}>
				{m.tunnels_external_unmark()}
			</RowMenuItem>
		{/if}
		{#if t.removable && !t.foreign}
			<RowMenuItem
				divider={t.isAWG}
				danger
				{close}
				title={m.tunnels_awg_delete_iface_title({ name: t.interfaceName })}
				onclick={() => handlers.handleExternalDelete(t.interfaceName)}
			>
				{m.common_delete()}
			</RowMenuItem>
		{/if}
	{/if}
{/snippet}

<TunnelSection title={m.tunnels_external_section_title()} description={m.tunnels_external_section_desc()} count={list.length}>
	<TunnelTable
		{columns}
		{rows}
		nameSortKey="name"
		sortBy={$awgTunnelTableSort.sortBy ?? undefined}
		sortAsc={$awgTunnelTableSort.sortAsc}
		onsort={(key) => handlers.handleAwgSortChange(key as AwgTunnelSortKey)}
		menu={rowMenu}
		ariaLabel={m.tunnels_external_section_title()}
	/>
</TunnelSection>
