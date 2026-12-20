<script lang="ts">
	// Прежняя таблица клиентов системного сервера (перенесена из ServerCard
	// без изменений поведения). Заменяется таблицей «Клиенты» в Task 5.
	import { m } from '$lib/i18n';
	import type { WireguardServer, WireguardServerPeer, ManagedPeer, ManagedPeerStats } from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import { Plus } from 'lucide-svelte';
	import { Button } from '$lib/components/ui';
	import AddSystemPeerModal from '../AddSystemPeerModal.svelte';
	import EditSystemPeerModal from '../EditSystemPeerModal.svelte';
	import PeerConfModal from '../PeerConfModal.svelte';
	import PeerSortControls from '../PeerSortControls.svelte';
	import ManagedPeerTable from '../ManagedPeerTable.svelte';
	import { comparePeerFieldsDirected } from '$lib/utils/peerSort';
	import { peerSort } from '$lib/stores/peerSort';
	import { countActiveSystemPeers } from '$lib/utils/serverPeerActivity';
	import { systemPeerTunnelIP } from '$lib/utils/serverPeerOptions';

	interface Props {
		server: WireguardServer;
		isMarked: boolean;
		routerIP: string;
		/** Клиент без сохранённых ключей у помеченного сервера — генератор по ключу. */
		onconfgen: (publicKey: string) => void;
	}

	let { server, isMarked, routerIP, onconfgen }: Props = $props();

	let addPeerOpen = $state(false);
	let editPeerOpen = $state(false);
	let confModalOpen = $state(false);
	let selectedPeer = $state<WireguardServerPeer | null>(null);
	let confPubkey = $state('');
	let confPeerName = $state('');
	let searchQuery = $state('');
	let togglingPeerKeys = $state(new Set<string>());

	let onlineCount = $derived(countActiveSystemPeers(server.peers));
	let totalPeers = $derived((server.peers ?? []).length);

	function toManagedPeer(p: WireguardServerPeer): ManagedPeer {
		return {
			publicKey: p.publicKey,
			privateKey: '',
			presharedKey: '',
			description: p.description,
			tunnelIP: systemPeerTunnelIP(p),
			enabled: p.enabled,
		};
	}

	function getPeerStats(publicKey: string): ManagedPeerStats | undefined {
		const p = (server.peers ?? []).find((peer) => peer.publicKey === publicKey);
		if (!p) return undefined;
		return {
			publicKey: p.publicKey,
			endpoint: p.endpoint || '-',
			rxBytes: p.rxBytes,
			txBytes: p.txBytes,
			lastHandshake: p.lastHandshake,
			online: p.online,
		};
	}

	let sortedPeers = $derived.by(() => {
		let peers = server.peers ?? [];
		if (searchQuery) {
			const q = searchQuery.toLowerCase();
			peers = peers.filter(
				(p) =>
					(p.description || '').toLowerCase().includes(q) ||
					systemPeerTunnelIP(p).toLowerCase().includes(q),
			);
		}
		const sortBy = $peerSort.sortBy;
		if (sortBy === null) return peers.map(toManagedPeer);
		return [...peers]
			.sort((a, b) => {
				const sa = getPeerStats(a.publicKey);
				const sb = getPeerStats(b.publicKey);
				return comparePeerFieldsDirected(
					{
						name: a.description || a.publicKey,
						ip: systemPeerTunnelIP(a),
						endpoint: sa?.endpoint || '-',
						rxBytes: sa?.rxBytes ?? null,
						txBytes: sa?.txBytes ?? null,
						online: sa?.online ?? null,
						lastHandshake: sa?.lastHandshake ?? null,
					},
					{
						name: b.description || b.publicKey,
						ip: systemPeerTunnelIP(b),
						endpoint: sb?.endpoint || '-',
						rxBytes: sb?.rxBytes ?? null,
						txBytes: sb?.txBytes ?? null,
						online: sb?.online ?? null,
						lastHandshake: sb?.lastHandshake ?? null,
					},
					sortBy,
					$peerSort.sortAsc,
				);
			})
			.map(toManagedPeer);
	});

	let peerMap = $derived(new Map((server.peers ?? []).map((p) => [p.publicKey, p])));

	function isPeerToggling(publicKey: string): boolean {
		return togglingPeerKeys.has(publicKey);
	}

	async function handleTogglePeer(peer: ManagedPeer) {
		if (togglingPeerKeys.has(peer.publicKey)) return;
		togglingPeerKeys = new Set(togglingPeerKeys).add(peer.publicKey);
		try {
			const fresh = await api.toggleSystemServerPeer(server.id, peer.publicKey, !peer.enabled);
			servers.applyMutationResponse(fresh);
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.common_error());
		} finally {
			const next = new Set(togglingPeerKeys);
			next.delete(peer.publicKey);
			togglingPeerKeys = next;
		}
	}

	async function doDeletePeer(peer: ManagedPeer) {
		try {
			const fresh = await api.deleteSystemServerPeer(server.id, peer.publicKey);
			servers.applyMutationResponse(fresh);
			notifications.success(m.servers_card_peer_deleted());
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_card_delete_failed());
			throw e;
		}
	}

	function openEditPeer(peer: ManagedPeer) {
		const raw = peerMap.get(peer.publicKey);
		if (!raw) return;
		selectedPeer = raw;
		editPeerOpen = true;
	}

	function openConf(peer: ManagedPeer) {
		// Клиент, созданный через AWG Manager, имеет сохранённые ключи —
		// показываем готовый .conf (и для перенесённых серверов тоже).
		if (peerMap.get(peer.publicKey)?.confAvailable) {
			confPubkey = peer.publicKey;
			confPeerName = peer.description || 'peer';
			confModalOpen = true;
			return;
		}
		if (isMarked) {
			// Ключей нет (клиент создан в веб-интерфейсе Keenetic) — генератор
			// собирает .conf по вручную введённому приватному ключу.
			onconfgen(peer.publicKey);
			return;
		}
		notifications.warning(m.servers_card_conf_unavailable());
	}
</script>

<div class="server-detail-card">
	<div class="peers-section">
		<div class="peers-header">
			<span class="peers-title">{m.servers_card_peers_title_online({ online: onlineCount, total: totalPeers })}</span>
			<div class="peers-controls">
				<PeerSortControls bind:searchQuery showSearch={totalPeers > 0} hideSortOnDesktop />
				<Button variant="secondary" size="sm" onclick={() => (addPeerOpen = true)} iconBefore={addPeerIcon}>
					{m.servers_peer_add_title()}
				</Button>
			</div>
		</div>

		{#if totalPeers === 0}
			<div class="empty-peers">{m.servers_card_no_peers()}</div>
		{:else}
			<ManagedPeerTable
				peers={sortedPeers}
				{getPeerStats}
				showPeerDownload
				showPeerActions
				showPeerToggle
				onTogglePeer={handleTogglePeer}
				{isPeerToggling}
				onOpenConf={openConf}
				onOpenEditPeer={openEditPeer}
				onDeletePeer={doDeletePeer}
			/>
		{/if}
	</div>
</div>

<AddSystemPeerModal
	bind:open={addPeerOpen}
	serverId={server.id}
	{server}
	{routerIP}
	onclose={() => (addPeerOpen = false)}
	onAdded={() => servers.invalidate()}
/>

{#if selectedPeer}
	<EditSystemPeerModal
		bind:open={editPeerOpen}
		serverId={server.id}
		peer={selectedPeer}
		{routerIP}
		onclose={() => {
			editPeerOpen = false;
			selectedPeer = null;
		}}
		onUpdated={() => servers.invalidate()}
	/>
{/if}

<PeerConfModal
	bind:open={confModalOpen}
	serverId={server.id}
	pubkey={confPubkey}
	peerName={confPeerName}
	kind="system"
	onclose={() => (confModalOpen = false)}
/>

{#snippet addPeerIcon()}
	<Plus size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}
