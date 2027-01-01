<!-- Закладка «Клиенты». -->
<script lang="ts">
	import { EmptyState } from '$lib/components/layout';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn } from '$lib/components/tunnels/table/types';
	import { ConfirmModal, RowMenuItem } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { notifyActionFailure, notifyDeleteFailure } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { deletePeer, resetTraffic } from './api';
	import ClientDrawer from './ClientDrawer.svelte';
	import { clientRows } from './clientRows';
	import ConfModal from './ConfModal.svelte';
	import ListBar from './ListBar.svelte';
	import { serverOn } from './serverState';
	import type { PeerView, ServerView } from './types';

	interface Props {
		server: ServerView;
		busy: Record<string, boolean>;
		ontoggle: (peer: PeerView, on: boolean) => void;
		/** Клиентов изменили: перечитать сервер. */
		onchanged: () => Promise<void>;
	}

	let { server, busy, ontoggle, onchanged }: Props = $props();

	/** Окна. Клиент — каким был при открытии. */
	let editing = $state.raw<{ peer?: PeerView }>();
	let showing = $state.raw<PeerView>();
	let deleting = $state.raw<PeerView>();
	const removal = new Request();

	const rows = $derived(
		clientRows(server.peers, server.state, busy, ontoggle, (peer) => (editing = { peer }), (peer) => (showing = peer)),
	);
	const byId = (key: string) => server.peers.find((p) => p.id === key)!;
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

	async function reset(peer: PeerView) {
		try {
			await resetTraffic(server.id, peer.id);
			await onchanged();
		} catch (e) {
			notifyActionFailure(m.m_awgserver_reset_failed(), e);
		}
	}

	async function remove() {
		const peer = deleting!;
		const done = await removal.run(() => deletePeer(server.id, peer.id));
		if (removal.error) notifyDeleteFailure(peer.name, removal.error);
		deleting = undefined;
		if (done) await onchanged();
	}
</script>

<!-- Нет сервера — добавлять некуда; неизвестен — кнопка ждёт. -->
{#if server.state !== 'missing'}
	<ListBar
		{summary}
		add={m.m_awgserver_add_client()}
		onadd={server.state === 'unknown' ? undefined : () => (editing = {})}
	/>
{/if}
{#if total === 0}
	<EmptyState
		title={m.m_awgserver_no_clients()}
		description={server.state === 'missing' ? undefined : m.m_awgserver_no_clients_hint()}
	/>
{:else}
	<TunnelTable {columns} {rows} nameLabel={m.m_awgserver_col_client()} ariaLabel={m.m_awgserver_tab_clients()}>
		{#snippet menu(row, close)}
			{@const peer = byId(row.key)}
			<RowMenuItem {close} onclick={() => (editing = { peer })}>{m.m_awgserver_edit()}</RowMenuItem>
			{#if peer.hasSecret}
				<RowMenuItem {close} onclick={() => (showing = peer)}>{m.m_awgserver_conf()}</RowMenuItem>
			{/if}
			<RowMenuItem {close} onclick={() => void reset(peer)}>{m.m_awgserver_reset()}</RowMenuItem>
			<RowMenuItem {close} danger divider onclick={() => (deleting = peer)}>{m.common_delete()}</RowMenuItem>
		{/snippet}
	</TunnelTable>
{/if}

{#if editing}
	<ClientDrawer server={server.id} wireguard={server.mode === 'wireguard'} peer={editing.peer} onclose={() => (editing = undefined)} onsaved={() => void onchanged()} />
{/if}
{#if showing}
	<ConfModal server={server.id} app={server.mode === 'wireguard' ? 'WireGuard' : 'AmneziaWG'} peer={showing} onclose={() => (showing = undefined)} />
{/if}
<ConfirmModal
	open={!!deleting}
	title={m.m_awgserver_delete_title({ name: deleting?.name ?? '' })}
	message={m.m_awgserver_delete_text()}
	busy={removal.busy}
	onConfirm={remove}
	onClose={() => (deleting = undefined)}
/>
