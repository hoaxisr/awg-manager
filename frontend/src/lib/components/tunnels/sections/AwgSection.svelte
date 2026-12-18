<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { Upload, Download } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button, RowMenuItem } from '$lib/components/ui';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
	import type { TunnelListItem, ExternalTunnel, SystemInfo } from '$lib/types';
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
		sysInfo: SystemInfo | null;
		nativewgHint: string;
		selectedBackend: 'nativewg' | 'kernel';
		dragOver: boolean;
		importing: boolean;
		exporting: boolean;
	}

	let {
		list,
		handlers,
		view,
		externals,
		sysInfo,
		nativewgHint,
		selectedBackend = $bindable(),
		dragOver,
		importing,
		exporting,
	}: Props = $props();

	// Панель импорта при непустом списке открывается кнопкой «Импорт из файла»:
	// там выбор бэкенда, как в пустом состоянии.
	let importOpen = $state(false);
	let fileInput = $state<HTMLInputElement>();

	// «Обзор» ведёт сюда по ?import=file: открыть панель и убрать параметр из адреса.
	onMount(() => {
		const url = new URL(window.location.href);
		if (url.searchParams.get('import') !== 'file') return;
		importOpen = true;
		url.searchParams.delete('import');
		void goto(url.pathname + url.search + url.hash, { replaceState: true, noScroll: true, keepFocus: true });
	});

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'server', label: m.tunnels_col_server(), sortKey: 'endpoint' },
		{ id: 'state', label: m.tunnels_col_state(), sortKey: 'status' },
		{ id: 'traffic', label: m.tunnels_col_traffic(), sortKey: 'traffic' },
	];

	const rows = $derived(awgRows(list, handlers, view));
	const byId = $derived(new Map(list.map((t) => [t.id, t])));
	const nativeOff = $derived(sysInfo !== null && !sysInfo.backendAvailability?.nativewg);
	const kernelOff = $derived(sysInfo !== null && !sysInfo.backendAvailability?.kernel);

	function pickFile(): void {
		fileInput?.click();
	}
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
	<Button variant="secondary" size="md" onclick={() => (importOpen = !importOpen)}>
		{m.tunnels_import_file()}
	</Button>
	<Button variant="secondary" size="md" iconBefore={exportIcon} disabled={exporting} onclick={handlers.handleExportAll}>
		{m.tunnels_export_all()}
	</Button>
{/snippet}

{#snippet importPanel()}
	<!-- svelte-ignore a11y_no_static_element_interactions -->
	<div
		class="awg-import"
		class:drag-over={dragOver}
		data-testid="awg-import-drop"
		ondrop={handlers.handleDrop}
		ondragover={handlers.handleDragOver}
		ondragleave={handlers.handleDragLeave}
	>
		{#if dragOver}
			<div class="import-state">
				<Upload size={32} strokeWidth={1.5} aria-hidden="true" />
				<span>{m.tunnels_awg_drop_release()}</span>
			</div>
		{:else if importing}
			<div class="import-state">
				<div class="spinner"></div>
				<span>{m.tunnels_awg_importing()}</span>
			</div>
		{:else}
			<button type="button" class="drop-hint" onclick={pickFile}>
				<Upload size={20} strokeWidth={1.5} aria-hidden="true" />
				<span>{m.tunnels_awg_drop_hint()}</span>
			</button>
			<div class="backend-selector" role="group" aria-label={m.tunnels_import_backend()}>
				<button
					type="button"
					class="backend-btn"
					class:selected={selectedBackend === 'nativewg'}
					disabled={nativeOff}
					title={nativewgHint}
					onclick={() => (selectedBackend = 'nativewg')}
				>
					NativeWG
				</button>
				<button
					type="button"
					class="backend-btn"
					class:selected={selectedBackend === 'kernel'}
					disabled={kernelOff}
					title={kernelOff ? sysInfo?.kernelModuleLoadError || m.tunnel_edit_backend_kernel_unloaded() : ''}
					onclick={() => (selectedBackend = 'kernel')}
				>
					Kernel
				</button>
			</div>
			{#if nativewgHint}
				<p class="backend-hint">{nativewgHint}</p>
			{/if}
		{/if}
	</div>
{/snippet}

{#snippet emptyBlock()}
	<p class="empty-title">{m.tunnels_awg_empty()}</p>
	<div class="empty-actions">
		<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => goto('/tunnels/new')}>
			{m.tunnels_add_tunnel()}
		</Button>
		<Button variant="secondary" size="md" onclick={pickFile}>{m.tunnels_import_file()}</Button>
		<Button variant="secondary" size="md" onclick={() => goto('/tunnels/new?tab=vpn')}>{m.tunnels_import_link()}</Button>
		{#if externals.length > 0}
			<Button variant="secondary" size="md" onclick={() => handlers.handleAdoptClick(externals[0].interfaceName)}>
				{m.tunnels_adopt_found({ count: externals.length })}
			</Button>
		{/if}
	</div>
	{@render importPanel()}
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byId.get(row.key)}
	{#if t}
		{@const f = awgMenuFlags(t, view)}
		<RowMenuItem {close} onclick={() => handlers.openDetail(t.id)}>{m.tunnels_menu_open()}</RowMenuItem>
		<RowMenuItem
			{close}
			disabled={f.locked}
			title={f.locked ? m.tunnels_card_locked_title() : undefined}
			onclick={() => goto(`/tunnels/${t.id}`)}
		>
			{m.common_edit()}
		</RowMenuItem>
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

<TunnelSection
	title={m.tunnels_awg_section_title()}
	description={m.tunnels_awg_section_desc()}
	count={list.length}
	actions={list.length > 0 ? headerActions : undefined}
	empty={emptyBlock}
>
	{#if importOpen}
		<div class="import-open">{@render importPanel()}</div>
	{/if}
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

<input type="file" accept=".conf" bind:this={fileInput} onchange={handlers.handleFileSelect} hidden />

<style>
	.empty-title {
		margin: 0 0 12px;
		font-size: 14px;
		color: var(--color-text-secondary);
	}

	.empty-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
		margin-bottom: 16px;
	}

	.import-open {
		margin-bottom: 12px;
	}

	.awg-import {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 12px;
		padding: 16px;
		border: 2px dashed var(--color-border);
		border-radius: 8px;
		transition: border-color var(--t-fast) ease, background var(--t-fast) ease;
	}

	.awg-import.drag-over {
		border-style: solid;
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	.import-state,
	.drop-hint {
		display: flex;
		align-items: center;
		gap: 8px;
		color: var(--color-accent);
		font-size: 15px;
		font-weight: 500;
	}

	.drop-hint {
		padding: 4px 8px;
		border: 0;
		border-radius: 4px;
		background: none;
		font: inherit;
		cursor: pointer;
	}

	.drop-hint:hover {
		background: var(--color-bg-hover);
	}

	.backend-selector {
		display: flex;
		gap: 8px;
	}

	.backend-btn {
		padding: 6px 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: transparent;
		font-family: var(--font-mono);
		font-size: 13px;
		color: var(--color-text-muted);
		cursor: pointer;
		transition: border-color var(--t-fast) ease, color var(--t-fast) ease, background var(--t-fast) ease;
	}

	.backend-btn:hover:not(:disabled) {
		border-color: var(--color-accent);
		color: var(--color-text-secondary);
	}

	.backend-btn.selected {
		border-color: var(--color-accent);
		color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	.backend-btn:disabled {
		opacity: 0.4;
		cursor: not-allowed;
	}

	.backend-hint {
		margin: 0;
		font-size: 12px;
		line-height: 1.4;
		color: var(--color-text-muted);
	}
</style>
