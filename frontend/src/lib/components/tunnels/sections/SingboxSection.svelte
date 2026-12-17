<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { Globe, LayoutGrid, Link } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { Button, Modal, RowMenuItem } from '$lib/components/ui';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import TunnelDiagnosticsModal from '$lib/components/testing/TunnelDiagnosticsModal.svelte';
	import { singboxDelayHistory, singboxTunnels, triggerDelayCheck } from '$lib/stores/singbox';
	import { bandwidthCheck, bandwidthSupported, checkBandwidth } from '$lib/stores/memberBandwidth.svelte';
	import { notifications } from '$lib/stores/notifications';
	import { getTrafficRates, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
	import { singboxTunnelTableSort, type SingboxTunnelSortKey } from '$lib/stores/tunnelTableSort';
	import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
	import { subscriptionName } from '$lib/utils/subscriptionMember';
	import type { SingboxTunnel } from '$lib/types';
	import type { SubscriptionActiveCardVM } from '$lib/components/subscriptions/subscriptionVMs';
	import TunnelSection from '../table/TunnelSection.svelte';
	import TunnelTable from '../table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import { singboxRows, type SingboxRowHandlers } from './singboxRows';

	interface Props {
		/** Уже отфильтрованные и отсортированные списки. */
		tunnels: SingboxTunnel[];
		activeCards: SubscriptionActiveCardVM[];
		/** График трафика (страница открывает модалку по тегу). */
		ondetail: (tag: string) => void;
		openWizard: (preselect: 'choose' | 'single' | 'inline' | 'url') => void;
		onsort: (key: SingboxTunnelSortKey) => void;
		/** Растёт — страница просит замерить задержки (после проверок AWG). */
		autoDelayCheckNonce?: number;
	}

	let { tunnels, activeCards, ondetail, openWizard, onsort, autoDelayCheckNonce = 0 }: Props = $props();

	const STAGGER_MS = 180;

	let shownServers = $state<Record<string, boolean>>({});
	let checking = $state<Record<string, boolean>>({});
	let deleting = $state<Record<string, boolean>>({});
	let deleteTag = $state<string | null>(null);
	let diagnostics = $state<{ key: string } | null>(null);
	let trafficTick = $state(0);

	$effect(() => subscribeTraffic(() => (trafficTick += 1)));

	// История трафика грузится один раз на тег (loadHistory идемпотентен).
	$effect(() => {
		const tags = [...tunnels.map((t) => t.tag), ...activeCards.map((c) => c.activeMember.tag)];
		untrack(() => tags.forEach((tag) => void loadHistory(tag)));
	});

	let lastNonce = 0;
	$effect(() => {
		const nonce = autoDelayCheckNonce;
		if (nonce <= 0 || nonce === lastNonce) return;
		lastNonce = nonce;
		const tags = untrack(() => [
			...tunnels.filter((t) => t.running === true).map((t) => t.tag),
			...activeCards.map((c) => c.activeMember.tag).filter(Boolean),
		]);
		const timers = tags.map((tag, i) => setTimeout(() => void check(tag), i * STAGGER_MS));
		return () => timers.forEach(clearTimeout);
	});

	async function check(tag: string): Promise<void> {
		if (checking[tag]) return;
		checking[tag] = true;
		try {
			await triggerDelayCheck(tag);
		} finally {
			checking[tag] = false;
		}
	}

	async function remove(tag: string): Promise<void> {
		deleting[tag] = true;
		deleteTag = null;
		try {
			singboxTunnels.applyMutationResponse(await api.singboxDeleteTunnel(tag));
		} catch (e) {
			if (!showOutboundReferencedError(e, tag, m.tunnels_referenced_entity_default())) {
				notifications.error(e instanceof Error ? e.message : m.tunnels_delete_failed());
			}
		} finally {
			deleting[tag] = false;
		}
	}

	const rowHandlers: SingboxRowHandlers = {
		openTunnel: (tag) => void goto(`/singbox/${encodeURIComponent(tag)}`),
		openSubscription: (id) => void goto(`/subscriptions/${id}`),
		serverVisible: (key) => shownServers[key] === true,
		toggleServer: (key) => (shownServers[key] = !shownServers[key]),
		latestRate: (tag) => {
			void trafficTick;
			const r = getTrafficRates(tag);
			return { rx: r.rx.at(-1) ?? 0, tx: r.tx.at(-1) ?? 0 };
		},
	};

	const columns: TunnelColumn[] = [
		{ id: 'type', label: m.tunnels_col_type(), sortKey: 'protocol' },
		{ id: 'server', label: m.tunnels_col_server(), sortKey: 'server' },
		{ id: 'state', label: m.tunnels_col_state(), sortKey: 'delay' },
		{ id: 'traffic', label: m.tunnels_col_traffic(), sortKey: 'traffic' },
	];

	const rows = $derived(singboxRows(tunnels, activeCards, rowHandlers, $singboxDelayHistory));
	const byTag = $derived(new Map(tunnels.map((t) => [t.tag, t])));
	const byKey = $derived(new Map(activeCards.map((c) => [`sub:${c.subscription.id}`, c])));
	const diagTunnel = $derived(diagnostics ? byTag.get(diagnostics.key) : undefined);
	const diagCard = $derived(diagnostics ? byKey.get(diagnostics.key) : undefined);
	const count = $derived(tunnels.length + activeCards.length);
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet headerActions()}
	<Button variant="primary" size="md" iconBefore={createIcon} onclick={() => openWizard('choose')}>
		{m.common_add()}
	</Button>
{/snippet}

{#snippet emptyBlock()}
	<p class="empty-title">{m.tunnels_awg_empty()}</p>
	<div class="empty-kinds">
		<button type="button" class="empty-kind-card" onclick={() => openWizard('single')}>
			<Link class="empty-kind-icon" size={28} strokeWidth={1.6} aria-hidden="true" />
			<div class="empty-kind-title">{m.tunnels_create_single_title()}</div>
			<div class="empty-kind-desc">{m.singbox_tabs_one_server_desc()}</div>
		</button>
		<button type="button" class="empty-kind-card" onclick={() => openWizard('inline')}>
			<LayoutGrid class="empty-kind-icon" size={28} strokeWidth={1.6} aria-hidden="true" />
			<div class="empty-kind-title">{m.tunnels_create_group_title()}</div>
			<div class="empty-kind-desc">{m.singbox_tabs_group_desc()}</div>
		</button>
		<button type="button" class="empty-kind-card" onclick={() => openWizard('url')}>
			<Globe class="empty-kind-icon" size={28} strokeWidth={1.6} aria-hidden="true" />
			<div class="empty-kind-title">{m.tunnels_create_sub_title()}</div>
			<div class="empty-kind-desc">{m.singbox_tabs_subscription_desc()}</div>
		</button>
	</div>
{/snippet}

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byTag.get(row.key)}
	{@const card = byKey.get(row.key)}
	{#if t}
		<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.tunnels_menu_open()}</RowMenuItem>
		<RowMenuItem {close} onclick={() => ondetail(t.tag)}>{m.tunnels_menu_traffic_chart()}</RowMenuItem>
		<RowMenuItem {close} disabled={checking[t.tag] === true} onclick={() => void check(t.tag)}>
			{m.tunnels_menu_check_delay()}
		</RowMenuItem>
		<RowMenuItem
			{close}
			disabled={!t.kernelInterface}
			title={t.kernelInterface ? undefined : m.singbox_no_kernel_iface()}
			onclick={() => (diagnostics = { key: t.tag })}
		>
			{m.tunnels_menu_diagnostics()}
		</RowMenuItem>
		<RowMenuItem divider danger {close} disabled={deleting[t.tag] === true} onclick={() => (deleteTag = t.tag)}>
			{m.common_delete()}
		</RowMenuItem>
	{:else if card}
		{@const tag = card.activeMember.tag}
		{@const sub = card.subscription}
		<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.tunnels_menu_open()}</RowMenuItem>
		<RowMenuItem {close} onclick={() => ondetail(tag)}>{m.tunnels_menu_traffic_chart()}</RowMenuItem>
		<RowMenuItem {close} disabled={checking[tag] === true} onclick={() => void check(tag)}>
			{m.tunnels_menu_check_delay()}
		</RowMenuItem>
		{#if $bandwidthSupported && !sub.lastError}
			<RowMenuItem {close} disabled={!!bandwidthCheck.tag} onclick={() => void checkBandwidth([tag])}>
				{m.subscriptions_bandwidth_check_member({ name: row.name })}
			</RowMenuItem>
		{/if}
		<RowMenuItem
			{close}
			disabled={!sub.selectorTag || sub.proxyIndex < 0}
			title={!sub.selectorTag || sub.proxyIndex < 0 ? m.subscriptions_test_no_iface() : undefined}
			onclick={() => (diagnostics = { key: row.key })}
		>
			{m.tunnels_menu_diagnostics()}
		</RowMenuItem>
	{/if}
{/snippet}

<TunnelSection
	title={m.tunnels_sb_section_title()}
	description={m.tunnels_sb_section_desc()}
	{count}
	actions={count > 0 ? headerActions : undefined}
	empty={emptyBlock}
>
	<TunnelTable
		{columns}
		{rows}
		nameSortKey="name"
		sortBy={$singboxTunnelTableSort.sortBy ?? undefined}
		sortAsc={$singboxTunnelTableSort.sortAsc}
		onsort={(key) => onsort(key as SingboxTunnelSortKey)}
		menu={rowMenu}
		ariaLabel={m.tunnels_sb_section_title()}
	/>
</TunnelSection>

<TunnelDiagnosticsModal
	open={diagnostics !== null}
	kind={diagCard ? 'subscription' : 'singbox'}
	targetId={diagCard ? (diagCard.subscription.selectorTag ?? '') : (diagTunnel?.tag ?? '')}
	displayName={diagCard ? subscriptionName(diagCard.subscription) : (diagTunnel?.tag ?? '')}
	subject={diagCard ? 'subscription' : 'tunnel'}
	iface={diagCard
		? diagCard.subscription.proxyIndex >= 0 ? `t2s${diagCard.subscription.proxyIndex}` : ''
		: diagTunnel?.kernelInterface}
	loading={false}
	onclose={() => (diagnostics = null)}
/>

<Modal open={deleteTag !== null} title={m.singbox_card_delete_title()} size="sm" onclose={() => (deleteTag = null)}>
	<p class="confirm-text">{m.tunnels_modals_delete_tunnel_lead()} <strong>{deleteTag}</strong>?</p>
	{#snippet actions()}
		<Button variant="ghost" size="md" onclick={() => (deleteTag = null)}>{m.common_cancel()}</Button>
		<Button variant="danger" size="md" onclick={() => deleteTag && void remove(deleteTag)}>{m.common_delete()}</Button>
	{/snippet}
</Modal>

<style>
	.empty-title {
		margin: 0 0 12px;
		font-size: 14px;
		color: var(--color-text-secondary);
	}

	.empty-kinds {
		display: grid;
		grid-template-columns: 1fr;
		gap: 0.7rem;
	}

	@media (min-width: 560px) {
		.empty-kinds {
			grid-template-columns: repeat(3, minmax(12rem, 1fr));
		}
	}

	.empty-kind-card {
		display: flex;
		flex-direction: column;
		gap: 0.45rem;
		padding: 1.1rem 1.2rem;
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: 8px;
		text-align: left;
		cursor: pointer;
		font: inherit;
		color: var(--color-text-primary);
		transition: border-color var(--t-fast) ease, background var(--t-fast) ease;
	}

	.empty-kind-card:hover {
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	.empty-kind-card:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.empty-kind-card :global(.empty-kind-icon) {
		color: var(--color-accent);
	}

	.empty-kind-title {
		font-weight: 600;
		font-size: 0.95rem;
	}

	.empty-kind-desc {
		color: var(--color-text-muted);
		font-size: 0.8rem;
		line-height: 1.4;
	}

	.confirm-text {
		margin: 0;
	}
</style>
