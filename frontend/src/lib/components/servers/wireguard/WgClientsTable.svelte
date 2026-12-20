<script lang="ts">
	// Таблица «Клиенты» сервера WireGuard в виде «Туннелей». Переключатель,
	// удаление и сброс счётчика строка делает сама (запрос → снимок в стор);
	// окна клиента и конфигурации открывает раздел сервера.
	import { m } from '$lib/i18n';
	import type { ManagedPeer, ManagedPeerStats, WireguardServerPeer } from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers, type ServersSnapshot } from '$lib/stores/servers';
	import { peerSort } from '$lib/stores/peerSort';
	import { Button, ConfirmModal, Input, RowMenuItem } from '$lib/components/ui';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import { comparePeerFieldsDirected, type PeerSortKey } from '$lib/utils/peerSort';
	import { stripHostMask, systemPeerTunnelIP } from '$lib/utils/serverPeerOptions';
	import { formatBytesLocale, formatRelativeTime } from '$lib/utils/format';

	interface Common {
		serverId: string;
		onadd: () => void;
		onedit: (publicKey: string) => void;
		onconf: (publicKey: string) => void;
	}
	// У системного сервера статистика — в самих пирах; у нашего null — не пришла.
	type Props = Common &
		(
			| { kind: 'managed'; peers: ManagedPeer[]; stats: ManagedPeerStats[] | null }
			| { kind: 'system'; peers: WireguardServerPeer[] }
		);

	const props: Props = $props();

	interface Client {
		key: string;
		name: string;
		ip: string;
		enabled: boolean;
		online: boolean | null;
		rx: number | null;
		tx: number | null;
		handshake: string;
		endpoint: string;
	}

	const clients = $derived.by<Client[]>(() => {
		if (props.kind === 'managed') {
			const byKey = new Map((props.stats ?? []).map((s) => [s.publicKey, s]));
			return props.peers.map((p) => {
				const s = byKey.get(p.publicKey);
				return client(p.publicKey, p.description, p.tunnelIP, p.enabled, s);
			});
		}
		return props.peers.map((p) => client(p.publicKey, p.description, systemPeerTunnelIP(p), p.enabled, p));
	});

	function client(
		key: string,
		description: string,
		tunnelIP: string,
		enabled: boolean,
		s: Pick<ManagedPeerStats, 'online' | 'rxBytes' | 'txBytes' | 'lastHandshake' | 'endpoint'> | undefined,
	): Client {
		return {
			key,
			name: description || `${key.slice(0, 8)}…`,
			ip: stripHostMask(tunnelIP),
			enabled,
			online: s ? s.online : null,
			rx: s ? s.rxBytes : null,
			tx: s ? s.txBytes : null,
			handshake: s?.lastHandshake ?? '',
			endpoint: s?.endpoint && s.endpoint !== '-' ? s.endpoint : '',
		};
	}

	// Статистика не пришла — сколько на связи, неизвестно: только общее число.
	const onlineCount = $derived(
		props.kind === 'managed' && props.stats === null ? null : clients.filter((c) => c.enabled && c.online).length,
	);

	// Поиск — только на время просмотра, не запоминается.
	let query = $state('');
	const found = $derived.by(() => {
		const q = query.trim().toLowerCase();
		if (!q) return clients;
		return clients.filter((c) => c.name.toLowerCase().includes(q) || c.ip.toLowerCase().includes(q));
	});

	const sorted = $derived.by(() => {
		const { sortBy, sortAsc } = $peerSort;
		if (!sortBy) return found;
		const fields = (c: Client) => ({
			name: c.name,
			ip: c.ip,
			endpoint: c.endpoint,
			rxBytes: c.rx,
			txBytes: c.tx,
			lastHandshake: c.handshake || null,
		});
		return [...found].sort((a, b) => comparePeerFieldsDirected(fields(a), fields(b), sortBy, sortAsc));
	});

	const columns = $derived<TunnelColumn[]>([
		{ id: 'text', key: 'address', label: m.servers_wg_col_address(), sortKey: 'ip', phone: true },
		{ id: 'traffic', label: m.servers_wg_col_traffic(), sortKey: 'traffic' },
		{ id: 'text', key: 'handshake', label: m.servers_wg_col_handshake(), sortKey: 'handshake' },
		{ id: 'text', key: 'from', label: m.servers_wg_col_from(), sortKey: 'endpoint', phone: true },
	]);

	let toggling = $state(new Set<string>());

	const rows = $derived<TunnelRowView[]>(
		sorted.map((c) => ({
			key: c.key,
			name: c.name,
			onopen: () => props.onedit(c.key),
			activity: c.enabled && c.online ? 'online' : 'offline',
			copy: c.ip || undefined,
			toggle: { checked: c.enabled, busy: toggling.has(c.key), disabled: toggling.has(c.key), onchange: () => toggle(c) },
			traffic: c.rx === null || c.tx === null ? '—' : `${formatBytesLocale(c.rx)} / ${formatBytesLocale(c.tx)}`,
			cells: {
				address: c.ip || '—',
				handshake: c.handshake ? formatRelativeTime(c.handshake) : '—',
				from: c.endpoint || '—',
			},
		})),
	);

	async function mutate(run: () => Promise<ServersSnapshot>, fallback: string): Promise<boolean> {
		try {
			servers.applyMutationResponse(await run());
			return true;
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : fallback);
			return false;
		}
	}

	async function toggle(c: Client): Promise<void> {
		if (toggling.has(c.key)) return;
		toggling = new Set(toggling).add(c.key);
		await mutate(
			() =>
				props.kind === 'managed'
					? api.toggleManagedPeer(props.serverId, c.key, !c.enabled)
					: api.toggleSystemServerPeer(props.serverId, c.key, !c.enabled),
			m.common_error(),
		);
		const next = new Set(toggling);
		next.delete(c.key);
		toggling = next;
	}

	let confirm = $state<{ action: 'delete' | 'reset'; client: Client } | null>(null);
	let busy = $state(false);

	async function runConfirmed(): Promise<void> {
		if (!confirm || busy) return;
		const { action, client: c } = confirm;
		busy = true;
		const ok =
			action === 'reset'
				? await mutate(() => api.resetManagedPeerTraffic(props.serverId, c.key), m.common_error())
				: await mutate(
						() =>
							props.kind === 'managed'
								? api.deleteManagedPeer(props.serverId, c.key)
								: api.deleteSystemServerPeer(props.serverId, c.key),
						m.servers_card_delete_failed(),
					);
		busy = false;
		if (!ok) return;
		notifications.success(action === 'reset' ? m.servers_wg_peer_reset_done() : m.servers_card_peer_deleted());
		confirm = null;
	}

	function byKey(key: string): Client | undefined {
		return clients.find((c) => c.key === key);
	}
</script>

<div class="wg-clients">
	<div class="wg-clients-head">
		<h3 class="wg-clients-title">
			{m.servers_wg_clients_title()}
			{#if clients.length}
				<span class="kv-muted">
					{onlineCount === null
						? m.servers_wg_clients_total({ total: clients.length })
						: m.servers_wg_clients_online({ online: onlineCount, total: clients.length })}
				</span>
			{/if}
		</h3>
		<div class="wg-clients-tools">
			{#if clients.length}
				<Input
					type="search"
					ariaLabel={m.servers_wg_clients_search_aria()}
					placeholder={m.tunnels_search_placeholder()}
					bind:value={query}
				/>
			{/if}
			<Button size="sm" onclick={props.onadd}>{m.servers_peer_add_title()}</Button>
		</div>
	</div>

	{#if clients.length === 0}
		<div class="kv-plate">{m.servers_wg_clients_empty()}</div>
	{:else if found.length === 0}
		<div class="kv-plate">{m.servers_wg_clients_not_found({ query: query.trim() })}</div>
	{:else}
		<TunnelTable
			ariaLabel={m.servers_wg_clients_title()}
			nameLabel={m.servers_wg_col_client()}
			nameSortKey="name"
			{columns}
			{rows}
			sortBy={$peerSort.sortBy ?? undefined}
			sortAsc={$peerSort.sortAsc}
			onsort={(key) => peerSort.toggleSort(key as PeerSortKey)}
		>
			{#snippet menu(row, close)}
				<RowMenuItem {close} onclick={() => props.onconf(row.key)}>{m.servers_wg_peer_menu_conf()}</RowMenuItem>
				<RowMenuItem {close} onclick={() => props.onedit(row.key)}>{m.common_edit()}</RowMenuItem>
				{#if props.kind === 'managed'}
					<RowMenuItem
						{close}
						onclick={() => {
							const c = byKey(row.key);
							if (c) confirm = { action: 'reset', client: c };
						}}
					>
						{m.servers_wg_peer_menu_reset()}
					</RowMenuItem>
				{/if}
				<RowMenuItem
					{close}
					danger
					onclick={() => {
						const c = byKey(row.key);
						if (c) confirm = { action: 'delete', client: c };
					}}
				>
					{m.common_delete()}
				</RowMenuItem>
			{/snippet}
		</TunnelTable>
	{/if}
</div>

{#if confirm?.action === 'reset'}
	<ConfirmModal
		open
		title={m.servers_wg_peer_reset_title()}
		message={m.servers_wg_peer_reset_message({ name: confirm.client.name })}
		confirmLabel={m.servers_wg_peer_menu_reset()}
		{busy}
		onConfirm={runConfirmed}
		onClose={() => !busy && (confirm = null)}
	/>
{:else if confirm?.action === 'delete'}
	<ConfirmModal
		open
		title={m.servers_peer_table_delete_title()}
		message={m.servers_peer_table_delete_message({ name: confirm.client.name })}
		secondary={m.servers_peer_table_delete_secondary({ ip: confirm.client.ip })}
		confirmLabel={m.common_delete()}
		variant="danger"
		{busy}
		onConfirm={runConfirmed}
		onClose={() => !busy && (confirm = null)}
	/>
{/if}

<style>
	.wg-clients {
		margin-top: 22px;
	}
	.wg-clients-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		margin-bottom: 8px;
	}
	.wg-clients-tools {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.wg-clients-title {
		margin: 0;
		font-size: 16px;
		font-weight: 700;
		color: var(--color-text-primary);
	}
	.wg-clients-title .kv-muted {
		margin-left: 8px;
		font-weight: 400;
	}
	/* Телефон: заголовок сверху, поиск и кнопка под ним с переносом. */
	@media (max-width: 760px) {
		.wg-clients-head {
			flex-direction: column;
			align-items: stretch;
		}
		.wg-clients-tools {
			flex-wrap: wrap;
		}
	}
</style>
