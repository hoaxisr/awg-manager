<script lang="ts">
	import { SvelteSet } from 'svelte/reactivity';
	import { Eye, EyeOff } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, IconButton, Input, RowMenu, RowMenuItem } from '$lib/components/ui';
	import { singboxDelayHistory, triggerDelayCheck } from '$lib/stores/singbox';
	import { subscriptionsStore } from '$lib/stores/subscriptions';
	import { bandwidthSupported, checkBandwidth } from '$lib/stores/memberBandwidth.svelte';
	import { notifications } from '$lib/stores/notifications';
	import { runWithConcurrency } from '$lib/utils/runWithConcurrency';
	import { formatHostPort } from '$lib/utils/endpoint';
	import type { Subscription, SubscriptionMember } from '$lib/types';
	import MemberBandwidthButton from '../MemberBandwidthButton.svelte';
	import MemberProtocolFilter from '../MemberProtocolFilter.svelte';
	import { extractMemberProtocols } from '../memberSelectors';
	import {
		createTunnelFromMember,
		excludeMembers,
		pickActiveMember,
		removeMember,
	} from '../memberActions';
	import { canPickActive, serverViews, type ServerView } from './subscriptionRows';

	interface Props {
		subscription: Subscription;
		activeTag: string | null;
		/** Только эти теги (поиск по строке подписки). */
		only?: Set<string>;
		onopenall: () => void;
	}

	let { subscription, activeTag, only, onopenall }: Props = $props();

	let query = $state('');
	let excludedProtocols = $state<Set<string>>(new Set());
	const shown = new SvelteSet<string>();
	let switching = $state<string | null>(null);
	let pending = $state<{ kind: 'exclude' | 'remove'; member: SubscriptionMember } | null>(null);
	let busy = $state(false);
	let rowsEl = $state<HTMLElement>();

	const canPick = $derived(canPickActive(subscription));
	const protocolOptions = $derived(extractMemberProtocols(subscription.members));
	const views = $derived(
		serverViews(subscription, {
			activeTag,
			delays: (tag) => {
				const history = $singboxDelayHistory.get(tag);
				return history && history.length > 0 ? history[history.length - 1] : null;
			},
			only,
			excludedProtocols,
			query,
		}),
	);

	function delayText(ms: number | null): string {
		if (ms === null) return '—';
		return ms > 0 ? m.tunnels_state_delay_ms({ ms }) : m.tunnels_state_delay_timeout();
	}

	function toggleProtocol(protocol: string): void {
		const next = new Set(excludedProtocols);
		if (next.has(protocol)) next.delete(protocol);
		else next.add(protocol);
		excludedProtocols = next;
	}

	function toggleAddress(tag: string): void {
		if (!shown.delete(tag)) shown.add(tag);
	}

	function checkAllDelays(): void {
		void runWithConcurrency(
			views.map((v) => v.tag),
			4,
			triggerDelayCheck,
		);
	}

	function memberOf(tag: string): SubscriptionMember | undefined {
		return subscription.members.find((x) => x.tag === tag);
	}

	/**
	 * radio — кружок, которым выбрали. checked={v.active} сменится только со свежим
	 * списком, поэтому отметки правим руками: при отказе снимаем выбранный, при
	 * успехе оставляем отмеченным только выбранный (у кружков разные name).
	 */
	async function pick(tag: string, radio?: HTMLInputElement): Promise<void> {
		if (switching) return;
		switching = tag;
		try {
			if (await pickActiveMember(subscription, tag)) {
				const picked = `active-${subscription.id}-${tag}`;
				rowsEl?.querySelectorAll<HTMLInputElement>('input.pick').forEach((el) => (el.checked = el.name === picked));
				subscriptionsStore.invalidate();
			}
		} catch (e) {
			if (radio) radio.checked = false;
			notifications.error(e instanceof Error ? e.message : m.subscriptions_picker_switch_failed());
		} finally {
			switching = null;
		}
	}

	async function createTunnel(tag: string): Promise<void> {
		const member = memberOf(tag);
		if (!member) return;
		// Ошибка уже показана уведомлением внутри действия.
		await createTunnelFromMember(subscription, member).catch(() => {});
	}

	function ask(kind: 'exclude' | 'remove', tag: string): void {
		const member = memberOf(tag);
		if (member) pending = { kind, member };
	}

	async function confirm(): Promise<void> {
		if (!pending || busy) return;
		const { kind, member } = pending;
		busy = true;
		try {
			if (kind === 'exclude') {
				await excludeMembers(subscription, [member.tag]);
			} else {
				await removeMember(subscription, member.tag);
			}
			subscriptionsStore.invalidate();
			pending = null;
		} catch (e) {
			notifications.error(
				e instanceof Error
					? e.message
					: kind === 'exclude'
						? m.subscriptions_members_exclude_failed()
						: m.subscriptions_members_delete_failed(),
			);
		} finally {
			busy = false;
		}
	}

	function pendingName(): string {
		const member = pending?.member;
		return member ? member.label || formatHostPort(member.server, member.port) : '';
	}
</script>

{#snippet delayCell(v: ServerView)}
	<span class="delay tone-{v.delayTone}">{delayText(v.delayMs)}</span>
{/snippet}

<div class="server-list">
	<div class="panel">
		<Button variant="secondary" size="sm" onclick={checkAllDelays} disabled={views.length === 0}>
			{m.subscriptions_server_check_delays()}
		</Button>
		{#if protocolOptions.length > 1}
			<MemberProtocolFilter
				options={protocolOptions}
				excluded={excludedProtocols}
				onToggle={toggleProtocol}
				onSelectAll={() => (excludedProtocols = new Set())}
				onClearAll={() => (excludedProtocols = new Set(protocolOptions.map((o) => o.protocol)))}
			/>
		{/if}
		<div class="search">
			<Input
				type="search"
				bind:value={query}
				placeholder={m.tunnels_search_placeholder()}
				ariaLabel={m.tunnels_search_label()}
			/>
		</div>
		<span class="count">{m.subscriptions_card_servers_count({ count: views.length })}</span>
		<Button variant="ghost" size="sm" onclick={onopenall}>{m.subscriptions_server_open_all()}</Button>
	</div>

	<div class="rows" bind:this={rowsEl}>
		{#each views as v (v.tag)}
			<div class="server-row" class:active={v.active}>
				<span class="pick-cell">
					{#if canPick}
						<!-- Своё имя у каждого кружка: в общей группе стрелки двигали бы выбор и
							каждый шаг переключал бы сервер на роутере. Выбор — только клик/пробел. -->
						<input
							type="radio"
							class="pick"
							name="active-{subscription.id}-{v.tag}"
							checked={v.active}
							aria-label={m.subscriptions_list_activate_aria({ name: v.name })}
							disabled={switching !== null}
							onchange={(e) => pick(v.tag, e.currentTarget)}
						/>
					{/if}
				</span>
				<span class="name">{v.name}</span>
				<span class="delay-cell">{@render delayCell(v)}</span>
				<span class="protocol">{v.protocol}</span>
				<span class="speed">
					<MemberBandwidthButton tag={v.tag} name={v.name} minKbps={subscription.urlTest?.bandwidthTest?.minKbps} />
				</span>
				<span class="address">
					{shown.has(v.tag) ? v.address : '••••••••'}
					<span class="eye">
						<IconButton
							ariaLabel={shown.has(v.tag)
								? m.subscriptions_server_hide_address_aria({ name: v.name })
								: m.subscriptions_server_show_address_aria({ name: v.name })}
							onclick={() => toggleAddress(v.tag)}
						>
							{#if shown.has(v.tag)}
								<EyeOff size={12} aria-hidden="true" />
							{:else}
								<Eye size={12} aria-hidden="true" />
							{/if}
						</IconButton>
					</span>
				</span>
				<span class="menu">
					<RowMenu ariaLabel={m.subscriptions_server_menu()}>
						{#snippet menu(close)}
							{#if canPick && !v.active}
								<RowMenuItem {close} onclick={() => pick(v.tag)}>{m.subscriptions_server_activate()}</RowMenuItem>
							{/if}
							<RowMenuItem {close} onclick={() => void triggerDelayCheck(v.tag)}>
								{m.subscriptions_server_check_delay()}
							</RowMenuItem>
							{#if $bandwidthSupported}
								<RowMenuItem {close} onclick={() => void checkBandwidth([v.tag])}>
									{m.subscriptions_server_check_speed()}
								</RowMenuItem>
							{/if}
							<RowMenuItem {close} onclick={() => createTunnel(v.tag)}>
								{m.subscriptions_server_to_tunnel()}
							</RowMenuItem>
							<RowMenuItem {close} divider onclick={() => ask('exclude', v.tag)}>
								{m.subscriptions_server_exclude()}
							</RowMenuItem>
							<RowMenuItem {close} danger onclick={() => ask('remove', v.tag)}>{m.common_delete()}</RowMenuItem>
						{/snippet}
					</RowMenu>
				</span>
			</div>
		{:else}
			<div class="empty">{m.subscriptions_server_none()}</div>
		{/each}
	</div>
</div>

<ConfirmModal
	open={pending !== null}
	title={pending?.kind === 'remove' ? m.subscriptions_members_remove_title() : m.subscriptions_members_exclude_title()}
	message={`${m.subscriptions_list_col_server()} ${pendingName()} ${
		pending?.kind === 'remove' ? m.subscriptions_members_remove_after() : m.subscriptions_members_exclude_after()
	}`}
	secondary={pending?.kind === 'remove' && subscription.members.length === 1
		? m.subscriptions_members_remove_last_warning()
		: undefined}
	confirmLabel={pending?.kind === 'exclude' ? m.subscriptions_list_exclude_btn() : undefined}
	{busy}
	onConfirm={confirm}
	onClose={() => {
		if (!busy) pending = null;
	}}
/>

<style>
	.server-list {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}

	.panel {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}

	.search {
		flex: 1 1 160px;
		min-width: 120px;
		max-width: 280px;
	}

	.count {
		margin-left: auto;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	/* ≈ 8 строк по 40px; дальше прокрутка. */
	.rows {
		max-height: 320px;
		overflow-y: auto;
		border: 1px solid var(--color-border);
		border-radius: 8px;
		background: var(--color-bg-primary);
	}

	.server-row {
		display: grid;
		grid-template-columns: 24px minmax(0, 2fr) 90px 90px auto minmax(0, 1.5fr) auto;
		align-items: center;
		gap: 8px;
		min-height: 40px;
		padding: 0 8px;
		border-bottom: 1px solid var(--color-border);
		font-size: 14px;
	}

	.server-row:last-child {
		border-bottom: 0;
	}

	.name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-weight: 500;
	}

	.protocol {
		color: var(--color-text-muted);
	}

	.address {
		font-family: var(--font-mono);
		color: var(--color-text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.eye {
		margin-left: 6px;
	}

	.pick {
		margin: 0;
		accent-color: var(--color-accent);
		cursor: pointer;
	}

	.delay.tone-success {
		color: var(--color-success);
	}

	.delay.tone-warning {
		color: var(--color-warning);
	}

	.delay.tone-danger {
		color: var(--color-error);
	}

	.delay.tone-muted {
		color: var(--color-text-muted);
	}

	.empty {
		padding: 12px;
		color: var(--color-text-muted);
	}

	/* Телефон: 760 = TUNNEL_MOBILE_LAYOUT_MAX_WIDTH_PX. Две линии: кружок+имя / задержка+протокол. */
	@media (max-width: 760px) {
		.server-row {
			grid-template-columns: 24px auto minmax(0, 1fr) auto auto;
			grid-template-areas:
				'pick name  name  name  menu'
				'.    delay proto speed menu';
			row-gap: 2px;
			padding: 6px 8px;
		}

		.pick-cell {
			grid-area: pick;
		}

		.name {
			grid-area: name;
		}

		.menu {
			grid-area: menu;
		}

		.delay-cell {
			grid-area: delay;
		}

		.protocol {
			grid-area: proto;
			font-size: 13px;
		}

		.speed {
			grid-area: speed;
		}

		.address {
			display: none;
		}
	}
</style>
