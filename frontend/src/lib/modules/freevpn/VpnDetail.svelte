<!-- Одно подключение: выключатель, состояние, сервер, счётчики. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Copy } from 'lucide-svelte';
	import type { L10n } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import MoreSettings from '$lib/components/routing/MoreSettings.svelte';
	import { Badge, Button, IconButton, Toggle } from '$lib/components/ui';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { formatBytes } from '$lib/utils/format';
	import { latencyText } from '$lib/utils/latencyText';
	import type { CheckEntry, PublicWarpAccount } from './api';
	import ChecksStrip from '$lib/components/tunnels/ChecksStrip.svelte';
	import { emptySearch, swapsText } from './history';
	import { outage, serverAge } from './outage';
	import { placeLabel } from './places';
	import { contactText, unchecked, type VpnRow } from './rows';
	import StateNotice from './StateNotice.svelte';
	import Reason from './Reason.svelte';
	import Rows from './Rows.svelte';
	import { slowness } from './slow';

	interface Props {
		/** Аккаунт — только у WARP: из него строка «Тариф». */
		row: VpnRow & { account?: PublicWarpAccount | null };
		checks: CheckEntry[];
		locale: keyof L10n;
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
		/** Открыть «Смена сервера». */
		ontune: () => void;
		/** Открыть историю смен. */
		onhistory: () => void;
		/** Почему сервер сейчас не сменить. */
		blocked?: string;
		/** Причина сбоя уже названа над подключением. */
		explained?: boolean;
		/** Второй выход рядом с кнопкой, когда связи нет. */
		escape?: Snippet;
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
		blocked = '',
		explained = false,
		escape,
		children,
	}: Props = $props();

	const place = $derived(placeLabel(row.colo, locale, row.country));
	const age = $derived(serverAge(row));
	const latency = $derived(latencyText(row.check));
	const trouble = $derived(switching || explained ? null : outage(row, locale));
	const slow = $derived(switching || explained ? null : slowness(row));
	const limit = $derived(row.check?.settings.maxLatencyMs);
	const plan = $derived.by(() => {
		if (!row.account) return '';
		if (row.account.licenseUnverified) return m.m_freevpn_plan_unverified();
		return row.account.warpPlus ? 'WARP+' : m.m_freevpn_plan_free();
	});
</script>

{#snippet autoOff()}
	<Button variant="link" disabled={stopping} onclick={onautooff}>{m.m_freevpn_auto_off()}</Button>
{/snippet}

{#snippet search()}
	<Button variant="primary" size="md" disabled={busy || blocked !== ''} onclick={onswitch}>
		{#if row.vpn === 'ProtonVPN'}
			{m.m_freevpn_switch()}
		{:else}
			{row.auto?.enabled ? m.m_freevpn_search_now() : m.m_freevpn_find_other()}
		{/if}
	</Button>
	{@render escape?.()}
	{#if blocked}<p class="kv-desc">{blocked}</p>{/if}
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
	<span role="status"><Badge state={row.status.tone}>{row.status.text[locale]}</Badge></span>
</div>

{#if row.status.code === 'error'}
	<StateNotice tone="error" alert><Reason reason={row.reason} /></StateNotice>
{:else if trouble && row.status.code === 'swapping'}
	<!-- Автоматическую смену уже выключили — выключать нечего, поиск вот-вот остановится. -->
	<StateNotice tone="warn" text={trouble.text} action={row.auto?.enabled ? autoOff : undefined}>{trouble.title}</StateNotice>
{:else if trouble}
	<StateNotice tone="error" text={trouble.text} action={search}>{trouble.title}</StateNotice>
{:else if slow}
	<StateNotice tone="warn" text={slow.text}>{slow.title}</StateNotice>
{:else if row.status.code === 'paused'}
	<p class="paused">{m.m_freevpn_paused({ vpn: row.vpn })}</p>
{/if}
{#if row.stale}<p class="kv-muted stale">{m.m_freevpn_stale()}</p>{/if}

{#if !unchecked(row)}<ChecksStrip entries={checks} {locale} />{/if}

<div class="rows"><Rows>
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_server()}</span>
		<span class="kv-value">
			{#if place}<span>{place}</span>{/if}
			<span class="address">
				<span class:kv-muted={place !== ''}>{row.endpoint}</span>
				<IconButton ariaLabel={m.m_freevpn_copy_address()} title={m.common_copy()} onclick={() => copyNotify(row.endpoint)}>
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
			<span class="kv-label">{m.m_freevpn_auto_swap()}</span>
			<span class="kv-value linked">
				{#if !row.auto.enabled}
					{m.m_freevpn_if_down_keep()}
				{:else if !row.check.settings.enabled}
					{m.m_freevpn_if_down_unchecked()}
				{:else}
					{limit ? m.m_freevpn_slow_on({ ms: limit }) : m.m_freevpn_if_down_switch()}
				{/if}
				<Button variant="link" onclick={ontune}>{m.common_edit()}</Button>
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_swaps()}</span>
			<span class="kv-value linked">
				{swapsText(row.auto)}
				{#if row.auto.swaps.length > 0 || emptySearch(row.auto)}
					<Button variant="link" onclick={onhistory}>{m.m_freevpn_swaps_open()}</Button>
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
</Rows></div>

<!-- С плашкой действие уже в ней. -->
{#if !trouble}
	<div class="kv-actions">
		<Button size="md" disabled={busy || blocked !== '' || !row.enabled} onclick={onswitch}>{m.m_freevpn_switch()}</Button>
		<p class="kv-desc">{blocked || m.m_freevpn_switch_keeps()}</p>
	</div>
{/if}

<div class="more">
	<Rows><MoreSettings>{@render children()}</MoreSettings></Rows>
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
</style>
