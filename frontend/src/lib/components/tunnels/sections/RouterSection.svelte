<!-- Раздел «Туннели роутера» на странице «Туннели»: только таблица, правка — в карточке. -->
<script lang="ts">
	import type { RouterTunnel } from '$lib/api/routerTunnels';
	import { LoadError } from '$lib/components/layout';
	import { m } from '$lib/i18n';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn } from '../table/types';
	import { routerRows, sortFilterRouter } from './routerRows';

	interface Props {
		/** Весь список; `null` — ещё не прочитан. */
		list: RouterTunnel[] | null;
		/** Отказ последнего чтения. */
		error: unknown;
		query: string;
		onretry: () => unknown;
	}

	let { list, error, query, onretry }: Props = $props();

	let asc = $state(true);
	let visible = $state<Record<string, boolean>>({});

	const columns: TunnelColumn[] = $derived([
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'server', label: m.tunnels_col_server() },
		{ id: 'state', label: m.tunnels_col_state() },
		{ id: 'text', key: 'handshake', label: m.tunnels_col_handshake() },
		{ id: 'traffic', label: m.tunnels_col_traffic() },
	]);
	const shown = $derived(sortFilterRouter(list ?? [], query, asc));
	const rows = $derived(routerRows(shown, { visible, toggle: (id) => (visible[id] = !visible[id]) }));
</script>

{#if shown.length > 0 || error}
	<TunnelSection
		title={m.tunnels_router_section_title()}
		description={m.tunnels_router_section_desc()}
		count={error && shown.length === 0 ? undefined : shown.length}
	>
		{#if error}
			<LoadError title={m.tunnels_router_load_failed()} {error} {onretry} />
		{/if}
		{#if shown.length > 0}
			<TunnelTable
				{columns}
				{rows}
				nameSortKey="name"
				sortBy="name"
				sortAsc={asc}
				onsort={() => (asc = !asc)}
				ariaLabel={m.tunnels_router_section_title()}
			/>
		{/if}
	</TunnelSection>
{/if}
