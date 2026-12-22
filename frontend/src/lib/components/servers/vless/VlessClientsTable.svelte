<script lang="ts">
	// Таблица «Клиенты» VLESS в виде «Туннелей». Переключатель, копирование UUID,
	// смену отпечатка и удаление строка делает сама; окна «Поделиться» и
	// «Автотуннель» открывает раздел.
	import { m } from '$lib/i18n';
	import type { XrayClient } from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { notifyDeleteFailure, notifyFailure, notifyToggleFailure } from '$lib/utils/failure';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { Button, ConfirmModal, RowMenuItem } from '$lib/components/ui';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';

	interface Props {
		clients: XrayClient[];
		onadd: () => void;
		onshare: (client: XrayClient) => void;
		onautotunnel: (client: XrayClient) => void;
		/** Клиенты изменились — раздел перечитывает данные. */
		onchanged: () => void;
	}

	let { clients, onadd, onshare, onautotunnel, onchanged }: Props = $props();

	const nameOf = (c: XrayClient) => c.remark || m.servers_xray_device_fallback();
	const shortId = (id: string) => (id.length > 12 ? `${id.slice(0, 4)}…${id.slice(-4)}` : id);

	const columns = $derived<TunnelColumn[]>([{ id: 'text', key: 'uuid', label: 'UUID' }]);

	let toggling = $state(new Set<string>());

	const rows = $derived<TunnelRowView[]>(
		clients.map((c) => ({
			key: c.id,
			name: nameOf(c),
			onopen: () => onshare(c),
			toggle: {
				checked: c.enabled,
				busy: toggling.has(c.id),
				disabled: toggling.has(c.id),
				onchange: () => void toggle(c),
			},
			cells: { uuid: { text: shortId(c.id), tone: 'muted', title: c.id } },
		})),
	);

	async function toggle(c: XrayClient): Promise<void> {
		if (toggling.has(c.id)) return;
		toggling = new Set(toggling).add(c.id);
		try {
			await api.toggleXrayClient(c.id, !c.enabled);
			notifications.success(
				c.enabled ? m.servers_xray_device_access_off({ name: nameOf(c) }) : m.servers_xray_device_access_on({ name: nameOf(c) }),
			);
			onchanged();
		} catch (e) {
			notifyToggleFailure(nameOf(c), !c.enabled, e);
		} finally {
			const next = new Set(toggling);
			next.delete(c.id);
			toggling = next;
		}
	}

	async function copyUuid(c: XrayClient): Promise<void> {
		if (await copyToClipboard(c.id)) notifications.success(m.servers_xray_uuid_copied());
	}

	let confirm = $state<{ action: 'delete' | 'rotate'; client: XrayClient } | null>(null);
	let busy = $state(false);

	async function runConfirmed(): Promise<void> {
		if (!confirm || busy) return;
		const { action, client: c } = confirm;
		busy = true;
		try {
			if (action === 'rotate') {
				await api.rotateXrayClientFP(c.id);
				notifications.success(m.servers_xray_fp_rotated({ name: nameOf(c) }));
			} else {
				await api.deleteXrayClient(c.id);
				notifications.success(m.servers_xray_device_deleted({ name: nameOf(c) }));
			}
			confirm = null;
			onchanged();
		} catch (e) {
			if (action === 'rotate') notifyFailure((reason) => m.servers_xray_fp_rotate_failed({ name: nameOf(c), reason }), e);
			else notifyDeleteFailure(nameOf(c), e);
		} finally {
			busy = false;
		}
	}

	const byId = (id: string) => clients.find((c) => c.id === id);
	function act(id: string, fn: (c: XrayClient) => void): void {
		const c = byId(id);
		if (c) fn(c);
	}
</script>

<div class="kv-sub">
	<div class="kv-sub-head">
		<h3 class="kv-sub-title">{m.servers_vless_clients_title()}</h3>
		<div class="kv-sub-tools">
			<Button size="sm" onclick={onadd}>{m.servers_vless_clients_add()}</Button>
		</div>
	</div>

	{#if clients.length === 0}
		<div class="kv-plate">{m.servers_vless_clients_empty()}</div>
	{:else}
		<TunnelTable ariaLabel={m.servers_vless_clients_title()} nameLabel={m.servers_wg_col_client()} {columns} {rows}>
			{#snippet menu(row, close)}
				<RowMenuItem {close} onclick={() => act(row.key, onshare)}>{m.servers_vless_menu_share()}</RowMenuItem>
				<RowMenuItem {close} onclick={() => act(row.key, onautotunnel)}>{m.servers_vless_menu_autotunnel()}</RowMenuItem>
				<RowMenuItem {close} onclick={() => act(row.key, (c) => void copyUuid(c))}>{m.servers_xray_copy_uuid()}</RowMenuItem>
				<RowMenuItem {close} onclick={() => act(row.key, (c) => (confirm = { action: 'rotate', client: c }))}>
					{m.servers_xray_rotate_fp()}
				</RowMenuItem>
				<RowMenuItem {close} danger onclick={() => act(row.key, (c) => (confirm = { action: 'delete', client: c }))}>
					{m.common_delete()}
				</RowMenuItem>
			{/snippet}
		</TunnelTable>
	{/if}
</div>

{#if confirm?.action === 'rotate'}
	<ConfirmModal
		open
		title={m.servers_xray_rotate_fp()}
		message={m.servers_xray_fp_rotate_confirm({ name: nameOf(confirm.client) })}
		confirmLabel={m.servers_xray_rotate_fp()}
		variant="primary"
		{busy}
		onConfirm={runConfirmed}
		onClose={() => !busy && (confirm = null)}
	/>
{:else if confirm?.action === 'delete'}
	<ConfirmModal
		open
		title={m.servers_vless_client_delete_title()}
		message={m.servers_xray_device_delete_confirm({ name: nameOf(confirm.client) })}
		confirmLabel={m.common_delete()}
		variant="danger"
		{busy}
		onConfirm={runConfirmed}
		onClose={() => !busy && (confirm = null)}
	/>
{/if}
