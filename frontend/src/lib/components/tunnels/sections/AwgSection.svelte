<!-- Раздел туннелей ядра на странице «Туннели»: таблица, кнопка добавления и меню строки. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { Button, RowMenuItem } from '$lib/components/ui';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import { checkLink, downloadConf, restartTunnel } from '$lib/utils/tunnelActions';
	import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
	import type { Tunnel } from '$lib/api/tunnels';
	import TunnelSpeedModal from '../speed/TunnelSpeedModal.svelte';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import { awgRows, canCheck, type AwgRowHandlers, type AwgRowView } from './awgRows';

	interface Props {
		/** Уже отфильтрованный и отсортированный список. */
		list: Tunnel[];
		handlers: AwgRowHandlers & {
			act(t: Tunnel, job: (t: Tunnel) => Promise<unknown>): void;
			requestDelete(t: Tunnel): void;
		};
		view: AwgRowView;
	}

	let { list, handlers, view }: Props = $props();

	const columns: TunnelColumn[] = $derived([
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'server', label: m.tunnels_col_server(), sortKey: 'endpoint' },
		{ id: 'state', label: m.tunnels_col_state(), sortKey: 'status' },
		{ id: 'text', key: 'handshake', label: m.tunnels_col_handshake(), sortKey: 'handshake' },
		{ id: 'traffic', label: m.tunnels_col_traffic(), sortKey: 'traffic' },
	]);

	const rows = $derived(awgRows(list, handlers, view));
	let measuring = $state<Tunnel | null>(null);
	const byId = $derived(new Map(list.map((t) => [t.id, t])));
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet headerActions()}
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => goto('/tunnels/new')}>
		{m.tunnels_add_tunnel()}
	</Button>
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byId.get(row.key)}
	{#if t}
		{@const busy = view.busy[t.id] !== undefined}
		<RowMenuItem {close} onclick={() => goto(`/tunnels/${t.id}`)}>{m.common_edit()}</RowMenuItem>
		{#if canCheck(t)}
			<RowMenuItem {close} disabled={busy} onclick={() => handlers.act(t, checkLink)}>{m.tunnels_menu_check()}</RowMenuItem>
			<RowMenuItem {close} onclick={() => (measuring = t)}>{m.tunnels_menu_speed()}</RowMenuItem>
		{/if}
		<!-- Туннелю через реле ядро `.conf` не отдаёт: настоящий сервер без реле с ним не работает. -->
		{#if t.relayPort === undefined}
			<RowMenuItem {close} disabled={busy} onclick={() => handlers.act(t, downloadConf)}>{m.tunnels_menu_conf()}</RowMenuItem>
		{/if}
		{#if t.enabled}
			<RowMenuItem {close} disabled={busy} onclick={() => handlers.act(t, restartTunnel)}>{m.tunnels_menu_restart()}</RowMenuItem>
		{/if}
		<RowMenuItem divider danger {close} disabled={busy} onclick={() => handlers.requestDelete(t)}>{m.common_delete()}</RowMenuItem>
	{/if}
{/snippet}

<TunnelSection
	title={m.tunnels_awg_section_title()}
	description={m.tunnels_awg_section_desc()}
	count={list.length}
	actions={headerActions}
>
	<TunnelTable
		{columns}
		{rows}
		nameSortKey="name"
		sortBy={$awgTunnelTableSort.sortBy ?? undefined}
		sortAsc={$awgTunnelTableSort.sortAsc}
		onsort={(key) => awgTunnelTableSort.toggleSort(key as AwgTunnelSortKey)}
		menu={rowMenu}
		ariaLabel={m.tunnels_awg_section_title()}
	/>
</TunnelSection>

{#if measuring}
	<TunnelSpeedModal tunnel={measuring} onclose={() => (measuring = null)} />
{/if}
