<!-- Закладка «Клиенты». -->
<script lang="ts">
	import { EmptyState } from '$lib/components/layout';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn } from '$lib/components/tunnels/table/types';
	import { m } from '$lib/i18n';
	import { clientRows } from './clientRows';
	import ListBar from './ListBar.svelte';
	import { serverOn } from './serverState';
	import type { PeerView, ServerView } from './types';

	interface Props {
		server: ServerView;
		busy: Record<string, boolean>;
		ontoggle: (peer: PeerView, on: boolean) => void;
	}

	let { server, busy, ontoggle }: Props = $props();

	const rows = $derived(clientRows(server.peers, server.state, busy, ontoggle));
	const columns: TunnelColumn[] = $derived([
		{ id: 'state', label: m.m_awgserver_col_link() },
		{ id: 'traffic', label: m.tunnels_col_traffic() },
	]);
	const total = $derived(server.peers.length);
	// Без сервера на роутере «на связи» не о чем считать.
	const known = $derived(serverOn(server.state) && server.peers.some((p) => p.online !== undefined));
	const summary = $derived(
		known
			? m.m_awgserver_summary_online({ online: server.peers.filter((p) => p.enabled && p.online).length, total })
			: m.m_awgserver_summary_clients({ total }),
	);
</script>

<ListBar {summary} add={m.m_awgserver_add_client()} />
{#if total === 0}
	<EmptyState title={m.m_awgserver_no_clients()} />
{:else}
	<TunnelTable {columns} {rows} nameLabel={m.m_awgserver_col_client()} ariaLabel={m.m_awgserver_tab_clients()} />
{/if}
