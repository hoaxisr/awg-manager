<script lang="ts">
	import { untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { Button, Modal, RowMenuItem } from '$lib/components/ui';
	import RichText from '$lib/components/ui/RichText.svelte';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import { TunnelDelaySparkBars } from '$lib/components/tunnels';
	import TunnelDiagnosticsModal from '$lib/components/testing/TunnelDiagnosticsModal.svelte';
	import TunnelSection from '$lib/components/tunnels/table/TunnelSection.svelte';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import { singboxDelayHistory, triggerDelayCheck } from '$lib/stores/singbox';
	import { subscriptionsStore } from '$lib/stores/subscriptions';
	import { readTunnelMobileLayout, subscribeTunnelMobileLayout } from '$lib/constants/singboxLayout';
	import { notifications } from '$lib/stores/notifications';
	import { getTrafficRates, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
	import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
	import { singboxDelayFromHistory } from '$lib/utils/singboxDelay';
	import { resolveSubscriptionMemberTag, subscriptionName } from '$lib/utils/subscriptionMember';
	import type { Subscription } from '$lib/types';
	import { rateText } from '$lib/components/tunnels/sections/singboxRows';
	import SubscriptionMembersTab from '../SubscriptionMembersTab.svelte';
	import SubscriptionServerList from './SubscriptionServerList.svelte';
	import { subscriptionMatches, subscriptionRowView } from './subscriptionRows';

	interface Props {
		subscriptions: Subscription[];
		query: string;
		liveActives: Record<string, string>;
		onadd: () => void;
		/** График трафика активного сервера. */
		ondetail: (tag: string) => void;
		/** Сколько строк прошло поиск — странице для «Ничего не найдено». */
		matches?: number;
	}

	let { subscriptions, query, liveActives, onadd, ondetail, matches = $bindable(0) }: Props = $props();

	// Раскрытые руками; раскрытие поиском сюда не пишется.
	const expanded = new SvelteSet<string>();
	// Раскрытые поиском, но свёрнутые руками; сбрасывается при смене запроса.
	const collapsedInSearch = new SvelteSet<string>();
	let busy = $state<Record<string, boolean>>({});
	let trafficTick = $state(0);
	let windowId = $state<string | null>(null);
	let diagnosticsId = $state<string | null>(null);
	let historyId = $state<string | null>(null);
	let pendingDelete = $state<string | null>(null);
	let deleting = $state(false);

	// Окно «Все серверы»: таблица, на телефоне — карточки (как на странице подписки).
	let mobile = $state(readTunnelMobileLayout());

	$effect(() => subscribeTraffic(() => (trafficTick += 1)));
	$effect(() => subscribeTunnelMobileLayout((v) => (mobile = v)));

	const searching = $derived(query.trim() !== '');
	const visible = $derived(
		subscriptions
			.map((sub) => ({ sub, found: subscriptionMatches(sub, query) }))
			.filter((x) => !searching || x.found.name || x.found.tags.size > 0),
	);
	const byId = $derived(new Map(subscriptions.map((s) => [s.id, s])));

	function activeTag(sub: Subscription): string {
		return resolveSubscriptionMemberTag(sub, liveActives[sub.id]);
	}

	// История трафика грузится один раз на тег (loadHistory идемпотентен).
	$effect(() => {
		const tags = visible.map((x) => activeTag(x.sub)).filter(Boolean);
		untrack(() => tags.forEach((tag) => void loadHistory(tag)));
	});

	function lastDelay(tag: string): number | null {
		const history = $singboxDelayHistory.get(tag);
		return history && history.length > 0 ? history[history.length - 1] : null;
	}

	function activeRate(tag: string): string | undefined {
		if (!tag) return undefined;
		void trafficTick;
		const r = getTrafficRates(tag);
		return rateText({ rx: r.rx.at(-1) ?? 0, tx: r.tx.at(-1) ?? 0 });
	}

	function autoExpanded(found: ReturnType<typeof subscriptionMatches>): boolean {
		return searching && !found.name && found.tags.size > 0;
	}

	async function toggle(sub: Subscription): Promise<void> {
		if (busy[sub.id]) return;
		busy[sub.id] = true;
		try {
			await api.updateSubscription(sub.id, { enabled: !sub.enabled });
			// Занят до свежего списка: иначе тумблер на миг вернулся бы в прежнее положение.
			await subscriptionsStore.refetch();
		} catch (e) {
			// Переключатель управляемый: без записи в стор он остаётся в прежнем положении.
			notifications.error(e instanceof Error ? e.message : String(e));
		} finally {
			busy[sub.id] = false;
		}
	}

	async function refresh(id: string): Promise<void> {
		try {
			await api.refreshSubscription(id);
			subscriptionsStore.invalidate();
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.subscriptions_members_refresh_failed());
		}
	}

	async function confirmDelete(): Promise<void> {
		const id = pendingDelete;
		if (!id || deleting) return;
		const sub = byId.get(id);
		deleting = true;
		try {
			await api.deleteSubscription(id);
			pendingDelete = null;
			await subscriptionsStore.refetch();
		} catch (e) {
			if (showOutboundReferencedError(e, sub ? subscriptionName(sub) : id, m.tunnels_entity_subscription())) {
				pendingDelete = null;
			} else {
				notifications.error(e instanceof Error ? e.message : m.tunnels_subscription_delete_failed());
			}
		} finally {
			deleting = false;
		}
	}

	function isOpen(id: string, found: ReturnType<typeof subscriptionMatches>): boolean {
		return expanded.has(id) || (autoExpanded(found) && !collapsedInSearch.has(id));
	}

	function flip(id: string, found: ReturnType<typeof subscriptionMatches>): void {
		if (!expanded.has(id) && autoExpanded(found)) {
			if (collapsedInSearch.has(id)) collapsedInSearch.delete(id);
			else collapsedInSearch.add(id);
		} else if (expanded.has(id)) expanded.delete(id);
		else expanded.add(id);
	}

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'state', label: m.subscriptions_col_active() },
		{ id: 'text', key: 'servers', label: m.subscriptions_col_servers() },
		{ id: 'text', key: 'updated', label: m.subscriptions_col_updated() },
		{ id: 'traffic', label: m.tunnels_col_traffic() },
	];

	const rows = $derived(
		visible.map(({ sub, found }) => {
			const tag = activeTag(sub);
			const member = sub.members.find((x) => x.tag === tag);
			return subscriptionRowView(sub, {
				activeName: tag ? member?.label?.trim() || tag : null,
				activeDelayMs: tag ? lastDelay(tag) : null,
				traffic: sub.lastError ? undefined : activeRate(tag),
				expanded: isOpen(sub.id, found),
				busy: busy[sub.id] === true,
				onopen: () => void goto(`/subscriptions/${sub.id}`),
				ontoggle: () => void toggle(sub),
				onexpand: () => flip(sub.id, found),
			});
		}),
	);
	const count = $derived(rows.length);
	const windowSub = $derived(windowId ? byId.get(windowId) : undefined);
	const diagSub = $derived(diagnosticsId ? byId.get(diagnosticsId) : undefined);
	const historySub = $derived(historyId ? byId.get(historyId) : undefined);
	const history = $derived(historySub ? ($singboxDelayHistory.get(activeTag(historySub)) ?? []) : []);
	const deleteLabel = $derived.by(() => {
		const sub = pendingDelete ? byId.get(pendingDelete) : undefined;
		return sub ? subscriptionName(sub) : (pendingDelete ?? '');
	});

	// Новый запрос — новое раскрытие: свёрнутое руками при прежнем не переносится.
	$effect(() => {
		void query;
		untrack(() => collapsedInSearch.clear());
	});

	$effect(() => {
		matches = rows.length;
	});
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet headerActions()}
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={onadd}>
		{m.subscriptions_tab_add()}
	</Button>
{/snippet}

{#snippet emptyBlock()}
	<p>{m.subscriptions_tab_empty_title()}</p>
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={onadd}>
		{m.subscriptions_tab_add()}
	</Button>
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const sub = byId.get(row.key)}
	{#if sub}
		{@const tag = activeTag(sub)}
		<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.tunnels_menu_open()}</RowMenuItem>
		<RowMenuItem {close} onclick={() => void refresh(sub.id)}>{m.subscriptions_members_refresh_now()}</RowMenuItem>
		<RowMenuItem {close} disabled={!tag} onclick={() => void triggerDelayCheck(tag)}>
			{m.subscriptions_server_check_delays()}
		</RowMenuItem>
		<!-- Не disabled: окно само объясняет, почему проверка недоступна (title на телефоне не виден). -->
		<RowMenuItem {close} onclick={() => (diagnosticsId = sub.id)}>
			{m.tunnels_menu_check()}
		</RowMenuItem>
		<RowMenuItem {close} disabled={!tag} onclick={() => (historyId = sub.id)}>
			{m.subscriptions_menu_delay_history()}
		</RowMenuItem>
		<RowMenuItem {close} disabled={!tag} onclick={() => ondetail(tag)}>{m.tunnels_menu_traffic_chart()}</RowMenuItem>
		<RowMenuItem {close} onclick={() => void goto(`/subscriptions/${sub.id}?tab=settings`)}>
			{m.common_edit()}
		</RowMenuItem>
		<RowMenuItem divider danger {close} onclick={() => (pendingDelete = sub.id)}>{m.common_delete()}</RowMenuItem>
	{/if}
{/snippet}

{#snippet expansion(row: TunnelRowView)}
	{@const entry = visible.find((x) => x.sub.id === row.key)}
	{#if entry}
		<SubscriptionServerList
			subscription={entry.sub}
			activeTag={activeTag(entry.sub)}
			only={searching && !entry.found.name ? entry.found.tags : undefined}
			onopenall={() => (windowId = entry.sub.id)}
		/>
	{/if}
{/snippet}

{#if searching && count === 0}
	<!-- Поиск без совпадений: раздел скрыт, как и остальные. -->
{:else}
	<TunnelSection
		title={m.subscriptions_section_title()}
		description={m.subscriptions_section_desc()}
		{count}
		actions={headerActions}
		empty={emptyBlock}
	>
		<TunnelTable {columns} {rows} menu={rowMenu} {expansion} ariaLabel={m.subscriptions_section_title()} />
	</TunnelSection>
{/if}

<Modal
	open={windowSub !== undefined}
	title={windowSub ? m.subscriptions_servers_window_title({ name: subscriptionName(windowSub) }) : ''}
	size="wide"
	onclose={() => (windowId = null)}
>
	{#if windowSub}
		<SubscriptionMembersTab
			subscription={windowSub}
			liveActiveMember={liveActives[windowSub.id]}
			layout={mobile ? 'compact' : 'list'}
			onUpdated={() => subscriptionsStore.invalidate()}
		/>
	{/if}
</Modal>

<TunnelDiagnosticsModal
	open={diagSub !== undefined}
	kind="subscription"
	targetId={diagSub?.selectorTag ?? ''}
	displayName={diagSub ? subscriptionName(diagSub) : ''}
	subject="subscription"
	iface={diagSub && diagSub.proxyIndex >= 0 ? `t2s${diagSub.proxyIndex}` : ''}
	loading={false}
	unavailableReason={!diagSub?.selectorTag || (diagSub?.proxyIndex ?? -1) < 0 ? m.subscriptions_test_no_iface() : undefined}
	onclose={() => (diagnosticsId = null)}
/>

<Modal
	open={historySub !== undefined}
	title={m.subscriptions_menu_delay_history()}
	size="sm"
	onclose={() => (historyId = null)}
>
	{#if history.length === 0}
		<p>{m.subscriptions_history_empty()}</p>
	{:else}
		<TunnelDelaySparkBars
			{history}
			state={singboxDelayFromHistory(history).state}
			maxBars={40}
			layout="list"
			title={m.subscriptions_card_delay_history()}
		/>
		<p>{history.slice(-40).map((ms) => (ms > 0 ? m.tunnels_state_delay_ms({ ms }) : m.tunnels_state_delay_timeout())).join(' · ')}</p>
	{/if}
</Modal>

<Modal
	open={pendingDelete !== null}
	title={m.tunnels_modals_delete_sub_title()}
	size="md"
	onclose={() => {
		if (!deleting) pendingDelete = null;
	}}
>
	<p><RichText text={m.tunnels_modals_delete_sub_message({ label: deleteLabel })} /></p>
	{#snippet actions()}
		<Button variant="ghost" size="md" disabled={deleting} onclick={() => (pendingDelete = null)}>{m.common_cancel()}</Button>
		<Button variant="danger" size="md" disabled={deleting} loading={deleting} onclick={() => void confirmDelete()}>
			{m.common_delete()}
		</Button>
	{/snippet}
</Modal>
