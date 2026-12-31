<!-- Раздел «Туннели роутера» на странице «Туннели»: только таблица, правка — в карточке. -->
<script lang="ts">
	import type { RouterTunnel } from '$lib/api/routerTunnels';
	import { m } from '$lib/i18n';
	import type { TunnelColumn } from '../table/types';
	import ListSection from './ListSection.svelte';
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

	let visible = $state<Record<string, boolean>>({});

	const columns: TunnelColumn[] = $derived([
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'server', label: m.tunnels_col_server() },
		{ id: 'state', label: m.tunnels_col_state() },
		{ id: 'text', key: 'handshake', label: m.tunnels_col_handshake() },
		{ id: 'traffic', label: m.tunnels_col_traffic() },
	]);
	const rows = (asc: boolean) =>
		routerRows(sortFilterRouter(list ?? [], query, asc), { visible, toggle: (id) => (visible[id] = !visible[id]) });
</script>

<ListSection
	title={m.tunnels_router_section_title()}
	description={m.tunnels_router_section_desc()}
	failed={m.tunnels_router_load_failed()}
	{columns}
	{rows}
	{error}
	{onretry}
/>
