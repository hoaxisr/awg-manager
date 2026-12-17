<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { Button, Modal, RowMenuItem } from '$lib/components/ui';
	import RichText from '$lib/components/ui/RichText.svelte';
	import LoadingSpinner from '$lib/components/layout/LoadingSpinner.svelte';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import TunnelSection from '$lib/components/tunnels/table/TunnelSection.svelte';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import { subscriptionGroupsStore } from '$lib/stores/subscriptions';
	import { notifications } from '$lib/stores/notifications';
	import type { Subscription, SubscriptionGroup } from '$lib/types';
	import SubscriptionGroupModal from '../SubscriptionGroupModal.svelte';
	import { serverGroupRowView } from './subscriptionRows';

	interface Props {
		subscriptions: Subscription[];
		query: string;
		/** Сколько строк прошло поиск — странице для «Ничего не найдено». */
		matches?: number;
	}

	let { subscriptions, query, matches = $bindable(0) }: Props = $props();

	let busy = $state<Record<string, boolean>>({});
	let modalOpen = $state(false);
	let editing = $state<SubscriptionGroup | null>(null);
	let pendingDelete = $state<SubscriptionGroup | null>(null);
	let deleting = $state(false);
	let subsSeen = $state(false);

	const snap = $derived($subscriptionGroupsStore);
	const firstLoad = $derived(snap.data === null && (snap.status === 'idle' || snap.status === 'loading'));
	const loadFailed = $derived(snap.data === null && snap.status === 'error');

	// Состав групп (memberCount) считает сервер из серверов подписок: список
	// подписок сменился — перечитать. Первый проход — монтирование, стор и так грузит.
	$effect(() => {
		void subscriptions;
		untrack(() => {
			if (subsSeen) subscriptionGroupsStore.invalidate();
			else subsSeen = true;
		});
	});

	const searching = $derived(query.trim() !== '');
	const groups = $derived.by(() => {
		const all = snap.data ?? [];
		const needle = query.trim().toLowerCase();
		return needle ? all.filter((g) => (g.label || g.tag).toLowerCase().includes(needle)) : all;
	});
	const byId = $derived(new Map(groups.map((g) => [g.id, g])));

	async function toggle(g: SubscriptionGroup): Promise<void> {
		if (busy[g.id]) return;
		busy[g.id] = true;
		try {
			await api.updateSubscriptionGroup(g.id, { enabled: !g.enabled });
			// Занят до свежего списка: иначе тумблер на миг вернулся бы в прежнее положение.
			await subscriptionGroupsStore.refetch();
		} catch (e) {
			// Переключатель управляемый: без записи в стор он остаётся в прежнем положении.
			notifications.error(e instanceof Error ? e.message : String(e));
		} finally {
			busy[g.id] = false;
		}
	}

	async function confirmDelete(): Promise<void> {
		if (!pendingDelete || deleting) return;
		deleting = true;
		try {
			await api.deleteSubscriptionGroup(pendingDelete.id);
			notifications.success(m.subscriptions_groups_deleted());
			pendingDelete = null;
			await subscriptionGroupsStore.refetch();
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.subscriptions_groups_delete_failed());
		} finally {
			deleting = false;
		}
	}

	function openEditor(g: SubscriptionGroup | null): void {
		editing = g;
		modalOpen = true;
	}

	const columns: TunnelColumn[] = [
		{ id: 'text', key: 'mode', label: m.subscriptions_col_mode() },
		{ id: 'text', key: 'servers', label: m.subscriptions_col_servers() },
		{ id: 'text', key: 'from', label: m.subscriptions_col_from() },
		{ id: 'text', key: 'port', label: m.subscriptions_col_port() },
	];

	const rows = $derived(
		groups.map((g) =>
			serverGroupRowView(g, subscriptions, {
				busy: busy[g.id] === true,
				onopen: () => void goto(`/subscriptions/groups/${encodeURIComponent(g.id)}`),
				ontoggle: () => void toggle(g),
			}),
		),
	);
	const count = $derived(rows.length);

	$effect(() => {
		matches = rows.length;
	});
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet headerActions()}
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => openEditor(null)}>
		{m.subscriptions_groups_create()}
	</Button>
{/snippet}

{#snippet emptyBlock()}
	{#if firstLoad}
		<LoadingSpinner size="sm" message={m.common_loading()} />
	{:else if loadFailed}
		<p>{m.subscriptions_groups_load_failed({ error: snap.error ?? '' })}</p>
	{:else}
		<p>{m.subscriptions_groups_empty()}</p>
		<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => openEditor(null)}>
			{m.subscriptions_groups_create()}
		</Button>
	{/if}
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const g = byId.get(row.key.replace(/^group:/, ''))}
	{#if g}
		<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.tunnels_menu_open()}</RowMenuItem>
		<RowMenuItem {close} onclick={() => openEditor(g)}>{m.common_edit()}</RowMenuItem>
		<RowMenuItem divider danger {close} onclick={() => (pendingDelete = g)}>{m.common_delete()}</RowMenuItem>
	{/if}
{/snippet}

{#if searching && count === 0}
	<!-- Поиск без совпадений: раздел скрыт, как и остальные. -->
{:else}
	<TunnelSection
		title={m.subscriptions_groups_section_title()}
		description={m.subscriptions_groups_hint()}
		{count}
		actions={headerActions}
		empty={emptyBlock}
	>
		<TunnelTable {columns} {rows} menu={rowMenu} ariaLabel={m.subscriptions_groups_section_title()} />
	</TunnelSection>
{/if}

<SubscriptionGroupModal
	open={modalOpen}
	group={editing}
	{subscriptions}
	onclose={() => (modalOpen = false)}
	onsaved={() => void subscriptionGroupsStore.refetch()}
/>

<Modal
	open={pendingDelete !== null}
	title={m.subscriptions_groups_delete_title()}
	size="md"
	onclose={() => {
		if (!deleting) pendingDelete = null;
	}}
>
	{#if pendingDelete}
		<p><RichText text={m.subscriptions_groups_delete_message({ label: pendingDelete.label })} /></p>
	{/if}
	{#snippet actions()}
		<Button variant="ghost" disabled={deleting} onclick={() => (pendingDelete = null)}>{m.common_cancel()}</Button>
		<Button variant="danger" disabled={deleting} loading={deleting} onclick={() => void confirmDelete()}>
			{deleting ? m.subscriptions_groups_deleting() : m.common_delete()}
		</Button>
	{/snippet}
</Modal>
