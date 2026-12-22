<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { RowMenuItem } from '$lib/components/ui';
	import { notifyFailure } from '$lib/utils/failure';
	import { setSystemCheckOff, systemCheckOff } from '$lib/utils/tunnelActions';
	import { startVisiblePoll } from '$lib/utils/visiblePoll';
	import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
	import type { SystemTunnel } from '$lib/types';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import { sortFilterSystemList } from '../tunnelPageSelectors';
	import { systemRows, type AwgRowView, type SystemSectionHandlers } from './awgRows';

	interface Props {
		/** Показываемые строки (после поиска). */
		list: SystemTunnel[];
		/** Все видимые системные туннели: проверки связи идут по ним, а не по `list`. */
		pollList: SystemTunnel[];
		handlers: SystemSectionHandlers;
		view: AwgRowView;
	}

	let { list, pollList, handlers, view }: Props = $props();

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_interface() },
		{ id: 'server', label: m.tunnels_col_server(), sortKey: 'endpoint' },
		{ id: 'state', label: m.tunnels_col_state(), sortKey: 'status' },
		{ id: 'ping', label: m.tunnels_col_ping() },
	];

	// Проверка связи системных туннелей — как была у SystemTunnelCard: раз в 60 с,
	// пока туннель поднят, спит в фоновой вкладке; выключается по туннелю.
	let checkOffOverride = $state<Record<string, boolean>>({});
	let results = $state<Record<string, { connected: boolean; latency: number | null }>>({});
	let checking = $state<Record<string, boolean>>({});

	function checkOff(id: string): boolean {
		return checkOffOverride[id] ?? systemCheckOff(id);
	}

	function toggleCheckOff(id: string): void {
		const off = !checkOff(id);
		checkOffOverride[id] = off;
		setSystemCheckOff(id, off);
		if (off) delete results[id];
	}

	/** manual — проверку попросил человек: об отказе сказать. */
	async function check(id: string, manual = false): Promise<void> {
		if (checking[id]) return;
		checking[id] = true;
		try {
			const r = await api.checkSystemTunnelConnectivity(id);
			results[id] = { connected: r.connected, latency: r.latency ?? null };
		} catch (e) {
			// Отказ самой проверки — не «нет связи»: итога просто нет.
			delete results[id];
			const t = pollList.find((s) => s.id === id);
			if (manual) notifyFailure((reason) => m.tunnel_check_failed({ name: t?.description || id, reason }), e);
		} finally {
			checking[id] = false;
		}
	}

	// Строка, а не массив: снимок туннелей новый на каждом событии трафика, и
	// эффект на массиве перезапускал бы опрос (а с ним немедленную проверку).
	const pollIds = $derived(
		pollList
			.filter((t) => t.status === 'up' && !checkOff(t.id))
			.map((t) => t.id)
			.join(','),
	);
	// Опросы ведём по id: появился или пропал один туннель — остальные не перезапускаются.
	const stops = new Map<string, () => void>();
	$effect(() => {
		const want = new Set(pollIds ? pollIds.split(',') : []);
		untrack(() => {
			for (const [id, stop] of stops) {
				if (want.has(id)) continue;
				stop();
				stops.delete(id);
			}
			for (const id of want) if (!stops.has(id)) stops.set(id, startVisiblePoll(() => check(id), 60000));
		});
	});
	$effect(() => () => {
		stops.forEach((stop) => stop());
		stops.clear();
	});

	const conns = $derived(new Map(Object.entries(results)));
	// Итоги проверок знает только раздел: порядок по состоянию — его, страница их не видит.
	const sorted = $derived(
		$awgTunnelTableSort.sortBy === 'status' ? sortFilterSystemList(list, '', 'status', $awgTunnelTableSort.sortAsc, conns) : list,
	);
	const rows = $derived(
		systemRows(sorted, { ...handlers, checkEnabled: (id) => !checkOff(id), check: (id) => check(id, true) }, { ...view, connectivity: conns, pingChecking: checking }),
	);
	const byId = $derived(new Map(list.map((t) => [t.id, t])));
</script>

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byId.get(row.key)}
	{#if t}
		{@const name = t.description || t.id}
		<RowMenuItem {close} onclick={() => goto(`/system-tunnels/${t.id}`)}>{m.common_edit()}</RowMenuItem>
		<RowMenuItem {close} onclick={() => handlers.openDetail(t.id)}>{m.tunnels_menu_traffic_chart()}</RowMenuItem>
		{#if t.status === 'up'}
			{#if !checkOff(t.id)}
				<RowMenuItem {close} disabled={checking[t.id] ?? false} onclick={() => void check(t.id, true)}>
					{m.tunnels_menu_check()}
				</RowMenuItem>
			{/if}
			<RowMenuItem {close} onclick={() => toggleCheckOff(t.id)}>
				{checkOff(t.id) ? m.tunnels_menu_check_on() : m.tunnels_menu_check_off()}
			</RowMenuItem>
		{/if}
		<RowMenuItem {close} onclick={() => handlers.openAwgDiagnostics(t.id, name, 'system')}>{m.tunnels_menu_diagnostics()}</RowMenuItem>
		<RowMenuItem
			divider
			{close}
			title={m.tunnels_move_to_servers_title({ name })}
			onclick={() => void handlers.markAsServer(t.id)}
		>
			{m.tunnels_menu_make_server()}
		</RowMenuItem>
	{/if}
{/snippet}

{#if list.length > 0}
	<TunnelSection title={m.tunnels_system_section_title()} description={m.tunnels_system_section_desc()} count={list.length}>
		<TunnelTable
			{columns}
			{rows}
			nameSortKey="name"
			sortBy={$awgTunnelTableSort.sortBy ?? undefined}
			sortAsc={$awgTunnelTableSort.sortAsc}
			onsort={(key) => handlers.handleAwgSortChange(key as AwgTunnelSortKey)}
			menu={rowMenu}
			ariaLabel={m.tunnels_system_section_title()}
		/>
	</TunnelSection>
{/if}
