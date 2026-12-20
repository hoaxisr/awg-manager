<script lang="ts">
	// Прежняя таблица клиентов managed-сервера (перенесена из ManagedServerCard
	// без изменений поведения). Заменяется таблицей «Клиенты» в Task 5.
	import { m } from '$lib/i18n';
	import type { ManagedServer, ManagedPeer, ManagedPeerStats, ManagedServerStats } from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import { Plus } from 'lucide-svelte';
	import { Button } from '$lib/components/ui';
	import AddManagedPeerModal from '../AddManagedPeerModal.svelte';
	import EditManagedPeerModal from '../EditManagedPeerModal.svelte';
	import PeerConfModal from '../PeerConfModal.svelte';
	import PeerSortControls from '../PeerSortControls.svelte';
	import ManagedPeerTable from '../ManagedPeerTable.svelte';
	import { comparePeerFieldsDirected } from '$lib/utils/peerSort';
	import { peerSort } from '$lib/stores/peerSort';
	import { countActiveManagedPeers } from '$lib/utils/serverPeerActivity';

	interface Props {
		server: ManagedServer;
		stats: ManagedServerStats | null;
		routerIP: string;
	}

	let { server, stats, routerIP }: Props = $props();

	let serverId = $derived(server.interfaceName);

	let addPeerOpen = $state(false);
	let editPeerOpen = $state(false);
	let confModalOpen = $state(false);
	let selectedPeer = $state<ManagedPeer | null>(null);
	let confPubkey = $state('');
	let confPeerName = $state('');
	let searchQuery = $state('');
	let togglingPeerKeys = $state(new Set<string>());

	function getPeerStats(publicKey: string): ManagedPeerStats | undefined {
		return stats?.peers?.find((p) => p.publicKey === publicKey);
	}

	let sortedPeers = $derived.by(() => {
		let peers = server.peers ?? [];
		if (searchQuery) {
			const q = searchQuery.toLowerCase();
			peers = peers.filter(
				(p) => (p.description || '').toLowerCase().includes(q) || p.tunnelIP.toLowerCase().includes(q),
			);
		}
		const sortBy = $peerSort.sortBy;
		if (sortBy === null) return peers;
		return [...peers].sort((a, b) => {
			const sa = getPeerStats(a.publicKey);
			const sb = getPeerStats(b.publicKey);
			return comparePeerFieldsDirected(
				{
					name: a.description || a.publicKey,
					ip: a.tunnelIP,
					endpoint: sa?.endpoint || '-',
					rxBytes: sa?.rxBytes ?? null,
					txBytes: sa?.txBytes ?? null,
					online: sa?.online ?? null,
					lastHandshake: sa?.lastHandshake ?? null,
				},
				{
					name: b.description || b.publicKey,
					ip: b.tunnelIP,
					endpoint: sb?.endpoint || '-',
					rxBytes: sb?.rxBytes ?? null,
					txBytes: sb?.txBytes ?? null,
					online: sb?.online ?? null,
					lastHandshake: sb?.lastHandshake ?? null,
				},
				sortBy,
				$peerSort.sortAsc,
			);
		});
	});

	let onlineCount = $derived(countActiveManagedPeers(server.peers, stats?.peers));

	async function handleTogglePeer(peer: ManagedPeer) {
		if (togglingPeerKeys.has(peer.publicKey)) return;
		togglingPeerKeys = new Set(togglingPeerKeys).add(peer.publicKey);
		try {
			const fresh = await api.toggleManagedPeer(serverId, peer.publicKey, !peer.enabled);
			servers.applyMutationResponse(fresh);
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.common_error());
		} finally {
			const next = new Set(togglingPeerKeys);
			next.delete(peer.publicKey);
			togglingPeerKeys = next;
		}
	}

	function isPeerToggling(publicKey: string): boolean {
		return togglingPeerKeys.has(publicKey);
	}

	async function doDeletePeer(peer: ManagedPeer) {
		try {
			const fresh = await api.deleteManagedPeer(serverId, peer.publicKey);
			servers.applyMutationResponse(fresh);
			notifications.success(m.servers_card_peer_deleted());
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_card_delete_failed());
			throw e;
		}
	}

	function openEditPeer(peer: ManagedPeer) {
		selectedPeer = peer;
		editPeerOpen = true;
	}

	function openConf(peer: ManagedPeer) {
		confPubkey = peer.publicKey;
		confPeerName = peer.description || 'peer';
		confModalOpen = true;
	}
</script>

<div class="server-detail-card">
	<div class="peers-section">
		<div class="peers-header">
			<span class="peers-title">
				{#if stats}{m.servers_card_peers_title_online({ online: onlineCount, total: (server.peers ?? []).length })}{:else}{m.servers_card_peers_title_total({ total: (server.peers ?? []).length })}{/if}
			</span>
			<div class="peers-controls">
				<PeerSortControls bind:searchQuery showSearch={(server.peers ?? []).length > 0} hideSortOnDesktop />
				<Button variant="secondary" size="sm" onclick={() => (addPeerOpen = true)} iconBefore={addPeerIcon}>
					{m.servers_peer_add_title()}
				</Button>
			</div>
		</div>

		{#if (server.peers ?? []).length === 0}
			<div class="empty-peers">{m.servers_card_no_peers()}</div>
		{:else}
			<ManagedPeerTable
				peers={sortedPeers}
				{getPeerStats}
				onTogglePeer={handleTogglePeer}
				{isPeerToggling}
				onOpenConf={openConf}
				onOpenEditPeer={openEditPeer}
				onDeletePeer={doDeletePeer}
			/>
		{/if}
	</div>
</div>

<AddManagedPeerModal bind:open={addPeerOpen} {serverId} {server} {routerIP} onclose={() => (addPeerOpen = false)} onAdded={() => {}} />

{#if selectedPeer}
	<EditManagedPeerModal
		bind:open={editPeerOpen}
		{serverId}
		peer={selectedPeer}
		{routerIP}
		onclose={() => {
			editPeerOpen = false;
			selectedPeer = null;
		}}
		onUpdated={() => {}}
	/>
{/if}

<PeerConfModal
	bind:open={confModalOpen}
	{serverId}
	pubkey={confPubkey}
	peerName={confPeerName}
	onclose={() => (confModalOpen = false)}
/>

{#snippet addPeerIcon()}
	<Plus size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}
