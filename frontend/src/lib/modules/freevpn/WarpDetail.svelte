<!-- Одно подключение WARP: выключатель, состояние, сервер, счётчики. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ChevronDown, ChevronUp, Copy } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Badge, Button, IconButton, Toggle } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { formatBytes, formatDate } from '$lib/utils/format';
	import { placeLabel } from './places';
	import { STATUS } from './status';
	import type { WarpRow } from './view';

	interface Props {
		row: WarpRow;
		locale: string;
		toggling: boolean;
		busy: boolean;
		ontoggle: (on: boolean) => void;
		onswitch: () => void;
		/** Дополнительные настройки — под раскрытием. */
		children: Snippet;
	}

	let { row, locale, toggling, busy, ontoggle, onswitch, children }: Props = $props();

	const status = $derived(STATUS[row.status]);
	const place = $derived(placeLabel(row.colo, row.loc, locale));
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
	<Badge state={status.badge}>{status.text()}</Badge>
</div>

{#if row.status === 'error'}
	<div class="why" role="alert">
		{m.m_freevpn_error_title()}
		{#if row.reason}<span>{row.reason}</span>{/if}
	</div>
{/if}
{#if row.stale}<p class="kv-muted stale">{m.m_freevpn_stale()}</p>{/if}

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
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_last_contact()}</span>
		<span class="kv-value">
			{row.handshake === null ? m.m_freevpn_no_contact() : formatDate(new Date(row.handshake * 1000).toISOString())}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_traffic()}</span>
		<span class="kv-value">{formatBytes(row.rx)} / {formatBytes(row.tx)}</span>
	</div>
	{#if plan}
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_plan()}</span>
			<span class="kv-value">{plan}</span>
		</div>
	{/if}
</div>

<div class="kv-actions">
	<Button size="md" disabled={busy || !row.enabled} onclick={onswitch}>{m.m_freevpn_switch()}</Button>
</div>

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
	.why {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--ndwu-color-red-15);
		border-radius: var(--radius-sm);
		background: var(--ndwu-color-red-10);
		overflow-wrap: anywhere;
	}
	.why span {
		display: block;
		margin-top: 2px;
		color: var(--color-text-secondary);
	}
	.stale {
		margin: 10px 0 0;
	}
	.rows {
		margin-top: 14px;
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
