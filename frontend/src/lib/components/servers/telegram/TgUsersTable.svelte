<script lang="ts">
	// Таблица «Пользователи» Telegram в виде «Туннелей». Переключатель строка
	// делает сама; ссылки, переименование и удаление открывает раздел.
	import { m, formatLocale } from '$lib/i18n';
	import type { TelegramUser } from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { notifyToggleFailure } from '$lib/utils/failure';
	import { Button, RowMenuItem } from '$lib/components/ui';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import { tgError } from '../telegram-proxy/tgProxyModel';

	interface Props {
		users: TelegramUser[];
		onadd: () => void;
		onreveal: (user: TelegramUser) => void;
		onrename: (user: TelegramUser) => void;
		ondelete: (user: TelegramUser) => void;
		/** Пользователи изменились — раздел перечитывает данные. */
		onchanged: () => void;
	}

	let { users, onadd, onreveal, onrename, ondelete, onchanged }: Props = $props();

	const columns = $derived<TunnelColumn[]>([{ id: 'text', key: 'created', label: m.servers_tg_col_created() }]);

	function created(iso?: string): string {
		if (!iso) return '—';
		const d = new Date(iso);
		return Number.isNaN(d.getTime()) ? '—' : d.toLocaleDateString(formatLocale());
	}

	let toggling = $state(new Set<string>());

	const rows = $derived<TunnelRowView[]>(
		users.map((u) => ({
			key: u.id,
			name: u.remark,
			onopen: () => onreveal(u),
			toggle: {
				checked: u.enabled,
				busy: toggling.has(u.id),
				disabled: toggling.has(u.id),
				onchange: () => void toggle(u),
			},
			cells: { created: { text: created(u.created_at), tone: 'muted' } },
		})),
	);

	async function toggle(u: TelegramUser): Promise<void> {
		if (toggling.has(u.id)) return;
		toggling = new Set(toggling).add(u.id);
		try {
			await api.tgWebProxyAction('update_user', { user_id: u.id, enabled: !u.enabled });
			notifications.success(
				u.enabled ? m.servers_tg_user_disabled({ name: u.remark }) : m.servers_tg_user_enabled({ name: u.remark }),
			);
			onchanged();
		} catch (e) {
			notifyToggleFailure(u.remark, !u.enabled, tgError(e));
		} finally {
			const next = new Set(toggling);
			next.delete(u.id);
			toggling = next;
		}
	}

	function act(id: string, fn: (u: TelegramUser) => void): void {
		const u = users.find((x) => x.id === id);
		if (u) fn(u);
	}
</script>

<div class="kv-sub">
	<div class="kv-sub-head">
		<h3 class="kv-sub-title">{m.servers_tg_users_title()}</h3>
		<div class="kv-sub-tools">
			<Button size="sm" onclick={onadd}>{m.servers_tg_users_add()}</Button>
		</div>
	</div>

	{#if users.length === 0}
		<div class="kv-plate">{m.tg_users_empty()}</div>
	{:else}
		<TunnelTable ariaLabel={m.servers_tg_users_title()} nameLabel={m.servers_tg_col_user()} {columns} {rows}>
			{#snippet menu(row, close)}
				<RowMenuItem {close} onclick={() => act(row.key, onreveal)}>{m.servers_tg_menu_links()}</RowMenuItem>
				<RowMenuItem {close} onclick={() => act(row.key, onrename)}>{m.servers_tg_user_rename()}</RowMenuItem>
				<RowMenuItem {close} danger onclick={() => act(row.key, ondelete)}>{m.common_delete()}</RowMenuItem>
			{/snippet}
		</TunnelTable>
	{/if}
</div>
