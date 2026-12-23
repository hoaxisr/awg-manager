<script lang="ts">
	import { goto } from '$app/navigation';
	import { Upload, Download } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button, RowMenuItem } from '$lib/components/ui';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
	import type { TunnelListItem, ExternalTunnel } from '$lib/types';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import { awgRows, awgMenuFlags, type AwgRowView, type AwgSectionHandlers } from './awgRows';

	interface Props {
		/** Уже отфильтрованный и отсортированный список. */
		list: TunnelListItem[];
		handlers: AwgSectionHandlers;
		view: AwgRowView;
		/** Найденные интерфейсы — для «подхватить» в пустом состоянии. */
		externals: ExternalTunnel[];
		dragOver: boolean;
		importing: boolean;
		exporting: boolean;
	}

	let { list, handlers, view, externals, dragOver, importing, exporting }: Props = $props();

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'server', label: m.tunnels_col_server(), sortKey: 'endpoint' },
		{ id: 'state', label: m.tunnels_col_state(), sortKey: 'status' },
		{ id: 'ping', label: m.tunnels_col_ping() },
		{ id: 'traffic', label: m.tunnels_col_traffic(), sortKey: 'traffic' },
	];

	const rows = $derived(awgRows(list, handlers, view));
	const byId = $derived(new Map(list.map((t) => [t.id, t])));
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet exportIcon()}
	<Download size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}

{#snippet headerActions()}
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => goto('/tunnels/new')}>
		{m.tunnels_add_tunnel()}
	</Button>
	<Button variant="secondary" size="md" iconBefore={exportIcon} disabled={exporting} onclick={handlers.handleExportAll}>
		{m.tunnels_export_all()}
	</Button>
{/snippet}

{#snippet emptyBlock()}
	<p class="empty-title">{m.tunnels_awg_empty()}</p>
	<div class="empty-actions">
		<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => goto('/tunnels/new')}>
			{m.tunnels_add_tunnel()}
		</Button>
		<Button variant="secondary" size="md" onclick={() => goto('/tunnels/new?tab=vpn')}>{m.tunnels_import_link()}</Button>
		{#if externals.length > 0}
			<Button variant="secondary" size="md" onclick={() => handlers.handleAdoptClick(externals[0].interfaceName)}>
				{m.tunnels_adopt_found({ count: externals.length })}
			</Button>
		{/if}
	</div>
	<p class="drop-hint">{m.tunnels_awg_drop_hint()}</p>
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byId.get(row.key)}
	{#if t}
		{@const f = awgMenuFlags(t, view)}
		<RowMenuItem
			{close}
			disabled={f.locked}
			title={f.locked ? m.tunnels_card_locked_title() : undefined}
			onclick={() => goto(`/tunnels/${t.id}`)}
		>
			{m.common_edit()}
		</RowMenuItem>
		<RowMenuItem {close} onclick={() => handlers.openDetail(t.id)}>{m.tunnels_menu_traffic_chart()}</RowMenuItem>
		{#if f.check}
			<RowMenuItem {close} disabled={f.checking} onclick={() => void handlers.checkPing(t.id)}>
				{m.tunnels_menu_check()}
			</RowMenuItem>
		{/if}
		<RowMenuItem {close} onclick={() => handlers.openAwgDiagnostics(t.id, t.name)}>{m.tunnels_menu_diagnostics()}</RowMenuItem>
		{#if f.checkSettings}
			<RowMenuItem {close} onclick={() => handlers.openConnectivitySettings(t)}>{m.tunnels_menu_check_settings()}</RowMenuItem>
		{/if}
		<RowMenuItem divider {close} onclick={() => handlers.handleLockClick(t.id)}>
			{f.locked ? m.tunnels_menu_unlock() : m.tunnels_menu_lock()}
		</RowMenuItem>
		<RowMenuItem
			divider
			danger
			{close}
			disabled={f.locked || f.deleting}
			title={f.locked ? m.tunnels_card_locked_title() : undefined}
			onclick={() => handlers.requestDelete(t.id)}
		>
			{m.common_delete()}
		</RowMenuItem>
	{/if}
{/snippet}

<!-- Файл .conf принимает весь раздел: туннель добавляется и включается сразу. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
	class="drop-zone"
	data-testid="awg-import-drop"
	ondrop={handlers.handleDrop}
	ondragover={handlers.handleDragOver}
	ondragleave={handlers.handleDragLeave}
>
	<TunnelSection
		title={m.tunnels_awg_section_title()}
		description={m.tunnels_awg_section_desc()}
		count={list.length}
		actions={list.length > 0 ? headerActions : undefined}
		empty={emptyBlock}
	>
		<TunnelTable
			{columns}
			{rows}
			nameSortKey="name"
			sortBy={$awgTunnelTableSort.sortBy ?? undefined}
			sortAsc={$awgTunnelTableSort.sortAsc}
			onsort={(key) => handlers.handleAwgSortChange(key as AwgTunnelSortKey)}
			menu={rowMenu}
			ariaLabel={m.tunnels_awg_section_title()}
		/>
	</TunnelSection>

	{#if dragOver || importing}
		<div class="drop-cover" role="status">
			{#if importing}
				<div class="spinner"></div>
				<span>{m.tunnels_awg_importing()}</span>
			{:else}
				<Upload size={28} strokeWidth={1.5} aria-hidden="true" />
				<span>{m.tunnels_awg_drop_release()}</span>
			{/if}
		</div>
	{/if}
</div>

<style>
	.drop-zone {
		position: relative;
	}

	/* Поверх раздела и без событий мыши: файл бросают на сам раздел. */
	.drop-cover {
		position: absolute;
		inset: -8px;
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 10px;
		padding: 16px;
		border: 2px dashed var(--color-accent);
		border-radius: 8px;
		background: color-mix(in srgb, var(--color-bg-primary) 88%, transparent);
		color: var(--color-accent);
		font-size: 15px;
		font-weight: 500;
		text-align: center;
		pointer-events: none;
	}

	.empty-title {
		margin: 0 0 12px;
		font-size: 14px;
		color: var(--color-text-secondary);
	}

	.empty-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}

	.drop-hint {
		margin: 12px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
