<!-- Одно подключение WARP: выключатель, состояние, сервер, счётчики. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ChevronDown, ChevronUp, Copy } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Badge, Button, IconButton, Toggle } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { formatBytes } from '$lib/utils/format';
	import type { CheckEntry } from './api';
	import ChecksStrip from './ChecksStrip.svelte';
	import { emptySearch, swapsText } from './history';
	import { latencyText, outage, serverAge } from './outage';
	import { placeLabel } from './places';
	import { STATUS, statusText } from './status';
	import { contactText, unchecked, type WarpRow } from './view';
	import WarpNotice from './WarpNotice.svelte';
	import WarpReason from './WarpReason.svelte';

	interface Props {
		row: WarpRow;
		checks: CheckEntry[];
		locale: string;
		toggling: boolean;
		busy: boolean;
		/** Сервер меняет пользователь: ход показан над подключением. */
		switching: boolean;
		/** Выключение автоматической смены ждёт ответа. */
		stopping: boolean;
		ontoggle: (on: boolean) => void;
		onswitch: () => void;
		/** Больше не менять сервер автоматически. */
		onautooff: () => void;
		/** Открыть «Если связь пропала». */
		ontune: () => void;
		/** Открыть историю смен. */
		onhistory: () => void;
		/** Дополнительные настройки — под раскрытием. */
		children: Snippet;
	}

	let {
		row,
		checks,
		locale,
		toggling,
		busy,
		switching,
		stopping,
		ontoggle,
		onswitch,
		onautooff,
		ontune,
		onhistory,
		children,
	}: Props = $props();

	const status = $derived(STATUS[row.status]);
	const place = $derived(placeLabel(row.colo, locale));
	const age = $derived(serverAge(row));
	const latency = $derived(latencyText(row.check));
	const trouble = $derived(switching ? null : outage(row, locale));
	const plan = $derived.by(() => {
		if (!row.account) return '';
		if (row.account.licenseUnverified) return m.m_freevpn_plan_unverified();
		return row.account.warpPlus ? 'WARP+' : m.m_freevpn_plan_free();
	});

	let more = $state(false);

	async function copyAddress(): Promise<void> {
		if (await copyToClipboard(row.endpoint)) notifications.success(m.common_copied());
		else notifications.error(m.tunnels_copy_failed());
	}
</script>

{#snippet autoOff()}
	<button type="button" class="kv-link" disabled={stopping} onclick={onautooff}>{m.m_freevpn_auto_off()}</button>
{/snippet}

{#snippet search()}
	<Button variant="primary" size="md" disabled={busy} onclick={onswitch}>
		{row.auto?.enabled ? m.m_freevpn_search_now() : m.m_freevpn_find_other()}
	</Button>
{/snippet}

<div class="top">
	<Toggle
		size="sm"
		spinner="overlay"
		checked={row.enabled}
		loading={toggling}
		controlled
		ariaLabel={m.m_freevpn_enabled({ name: row.name })}
		onchange={ontoggle}
	/>
	<b>{row.name}</b>
	<span role="status"><Badge state={status.badge}>{statusText(row)}</Badge></span>
</div>

{#if row.status === 'error'}
	<WarpNotice tone="error" alert><WarpReason reason={row.reason} /></WarpNotice>
{:else if trouble && row.status === 'swapping'}
	<!-- Автоматическую смену уже выключили — выключать нечего, поиск вот-вот остановится. -->
	<WarpNotice tone="warn" text={trouble.text} action={row.auto?.enabled ? autoOff : undefined}>{trouble.title}</WarpNotice>
{:else if trouble}
	<WarpNotice tone="error" text={trouble.text} action={search}>{trouble.title}</WarpNotice>
{:else if row.status === 'paused'}
	<p class="paused">{m.m_freevpn_paused()}</p>
{/if}
{#if row.stale}<p class="kv-muted stale">{m.m_freevpn_stale()}</p>{/if}

{#if !unchecked(row)}<ChecksStrip entries={checks} {locale} />{/if}

<div class="rows">
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_server()}</span>
		<span class="kv-value">
			{#if place}<span>{place}</span>{/if}
			<span class="address">
				<span class:kv-muted={place !== ''}>{row.endpoint}</span>
				<IconButton ariaLabel={m.m_freevpn_copy_address()} title={m.common_copy()} onclick={copyAddress}>
					<Copy size={14} aria-hidden="true" />
				</IconButton>
			</span>
			{#if age}<span class="kv-muted">{age}</span>{/if}
		</span>
	</div>
	{#if latency}
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_latency()}</span>
			<span class="kv-value">{latency}</span>
		</div>
	{/if}
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_last_contact()}</span>
		<span class="kv-value">{contactText(row.handshake)}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_traffic()}</span>
		<span class="kv-value">{formatBytes(row.rx)} / {formatBytes(row.tx)}</span>
	</div>
	{#if row.auto && row.check}
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_if_down()}</span>
			<span class="kv-value linked">
				{#if !row.auto.enabled}
					{m.m_freevpn_if_down_keep()}
				{:else}
					{row.check.settings.enabled ? m.m_freevpn_if_down_switch() : m.m_freevpn_if_down_unchecked()}
				{/if}
				<button type="button" class="kv-link" onclick={ontune}>{m.common_edit()}</button>
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_swaps()}</span>
			<span class="kv-value linked">
				{swapsText(row.auto)}
				{#if row.auto.swaps.length > 0 || emptySearch(row.auto)}
					<button type="button" class="kv-link" onclick={onhistory}>{m.m_freevpn_swaps_open()}</button>
				{/if}
			</span>
		</div>
	{/if}
	{#if plan}
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_plan()}</span>
			<span class="kv-value">{plan}</span>
		</div>
	{/if}
</div>

<!-- С плашкой действие уже в ней. -->
{#if !trouble}
	<div class="kv-actions">
		<Button size="md" disabled={busy || !row.enabled} onclick={onswitch}>{m.m_freevpn_switch()}</Button>
	</div>
{/if}

<div class="more">
	<button type="button" class="kv-link editor-more" aria-expanded={more} onclick={() => (more = !more)}>
		{more ? m.m_freevpn_less() : m.m_freevpn_more()}
		{#if more}<ChevronUp size={16} aria-hidden="true" />{:else}<ChevronDown size={16} aria-hidden="true" />{/if}
	</button>
	{#if more}{@render children()}{/if}
</div>

<style>
	.top {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 12px;
		margin-top: 16px;
	}
	.top b {
		min-width: 0;
		font-size: 16px;
		font-weight: 500;
		overflow-wrap: anywhere;
	}
	.stale {
		margin: 10px 0 0;
	}
	.paused {
		margin: 10px 0 0;
		font-size: 14px;
		color: var(--color-text-secondary);
	}
	.rows {
		margin-top: 14px;
	}
	.linked {
		column-gap: 14px;
	}
	.address {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.more {
		margin-top: 20px;
	}
	/* Подпись — над значением: рядом с ней значение со ссылкой рвётся на три строки. */
	@media (max-width: 760px) {
		.rows :global(.kv-row),
		.more :global(.kv-row) {
			grid-template-columns: minmax(0, 1fr);
			gap: 2px;
			min-height: 0;
			margin-top: 12px;
		}
	}
</style>
