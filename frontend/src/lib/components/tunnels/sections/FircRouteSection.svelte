<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { notifyFailure, notifyToggleFailure } from '$lib/utils/failure';
	import { api } from '$lib/api/client';
	import { Button, RowMenuItem } from '$lib/components/ui';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import { startVisiblePoll } from '$lib/utils/visiblePoll';
	import type { FircRouteState, FircRouteTunnel } from '$lib/types/firc';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import { fircRouteRows, setFircRouteEnable } from './fircRouteRows';

	interface Props {
		query: string;
		/** Сколько строк прошло поиск — странице для «Ничего не найдено». */
		matches?: number;
	}

	let { query, matches = $bindable(0) }: Props = $props();

	const EDITOR_URL = '/routing?tab=firc&firc=tunnels';
	const POLL_MS = 10_000;

	let routeTunnels = $state<FircRouteTunnel[] | null>(null);
	let states = $state<FircRouteState[]>([]);
	let unavailable = $state(false);
	let busy = $state(false);

	async function loadTunnels(): Promise<void> {
		try {
			routeTunnels = await api.fircGetRouteTunnels();
		} catch {
			unavailable = true;
		}
	}

	async function pollStates(): Promise<void> {
		try {
			states = await api.fircGetRouteStates();
			unavailable = false;
			if (routeTunnels === null) await loadTunnels();
		} catch {
			unavailable = true;
		}
	}

	onMount(() => {
		void loadTunnels();
		return startVisiblePoll(pollStates, POLL_MS);
	});

	async function toggle(id: string): Promise<void> {
		const current = routeTunnels?.find((t) => t.id === id);
		if (busy || !current) return;
		busy = true;
		try {
			await setFircRouteEnable(api, id, !current.enable);
		} catch (e) {
			notifyToggleFailure(routeName(id), !current.enable, e);
		} finally {
			// Список читается всегда: при сбое переключатель возвращается к фактическому enable.
			await loadTunnels();
			busy = false;
		}
	}

	function routeName(id: string): string {
		const t = routeTunnels?.find((r) => r.id === id);
		return t?.description || t?.device || id;
	}

	async function restart(id: string): Promise<void> {
		try {
			await api.fircRestartRouteTunnel(id);
		} catch (e) {
			notifyFailure((reason) => m.tunnels_restart_failed({ name: routeName(id), reason }), e);
		}
	}

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_device() },
		{ id: 'node', label: m.tunnels_col_node() },
		{ id: 'state', label: m.tunnels_col_state() },
		{ id: 'traffic', label: m.tunnels_col_traffic() },
	];

	const rows = $derived(
		fircRouteRows(routeTunnels ?? [], states, {
			now: Math.floor(Date.now() / 1000),
			query,
			busy,
			ontoggle: (id) => void toggle(id),
			onopen: () => void goto(EDITOR_URL),
		}),
	);
	const count = $derived(rows.length);
	const searching = $derived(query.trim() !== '');

	$effect(() => {
		matches = rows.length;
	});
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet headerActions()}
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => void goto(EDITOR_URL)}>
		{m.tunnels_add_tunnel()}
	</Button>
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.tunnels_menu_open()}</RowMenuItem>
	<RowMenuItem {close} onclick={() => void restart(row.key)}>{m.common_restart()}</RowMenuItem>
{/snippet}

{#if searching && rows.length === 0}
	<!-- Поиск без совпадений: раздел скрыт, как и остальные. -->
{:else if unavailable}
	<section class="firc-unavailable">
		<h2 class="firc-unavailable-title">{m.tunnels_firc_section_title()}</h2>
		<p class="firc-unavailable-text">{m.tunnels_firc_unavailable()}</p>
	</section>
{:else if routeTunnels !== null}
	<TunnelSection
		title={m.tunnels_firc_section_title()}
		description={m.tunnels_firc_section_desc()}
		{count}
		actions={headerActions}
	>
		<TunnelTable {columns} {rows} menu={rowMenu} ariaLabel={m.tunnels_firc_section_title()} />
	</TunnelSection>
{/if}

<style>
	.firc-unavailable {
		margin-bottom: 24px;
		padding: 12px 16px;
		border: 1px solid var(--color-border);
		border-radius: 8px;
		background: var(--color-bg-secondary);
	}

	.firc-unavailable-title {
		margin: 0 0 4px;
		font-size: 1rem;
		font-weight: 600;
		color: var(--color-text-secondary);
	}

	.firc-unavailable-text {
		margin: 0;
		font-size: 0.85rem;
		color: var(--color-text-muted);
	}
</style>
