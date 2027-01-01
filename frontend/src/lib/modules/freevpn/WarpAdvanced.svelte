<!-- Дополнительные настройки подключения. Ссылка строки появляется вместе со своим окном (`WarpWindows`). -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { latencyText } from '$lib/utils/latencyText';
	import type { FreeVpnConfig, ScanRoute } from './api';
	import { maskingText } from './masking';
	import { cityName, skipLabel } from './places';
	import { longDate, planText, type WarpRow } from './rows';
	import { scanViaLabel } from './scanVia';
	import type { WarpWindows } from './warpWindows.svelte';

	interface Props {
		row: WarpRow;
		config: FreeVpnConfig;
		routes: ScanRoute[];
		windows: WarpWindows;
		busy: boolean;
		/** Нет — подключений уже несколько, новое добавляют кнопкой над таблицей. */
		onadd?: () => void;
	}

	let { row, config, routes, windows, busy, onadd }: Props = $props();

	const server = $derived([cityName(row.colo, locale.current) || row.colo || row.endpoint, latencyText(row.check)].filter(Boolean).join(', '));
	const plan = $derived(planText(row.account));
	const registered = $derived(row.account?.createdAtUnix ? longDate(row.account.createdAtUnix) : '');
</script>

{#snippet line(label: string, value: string, action = '', onclick?: () => void, disabled = false)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value">
			{value}
			{#if onclick}<Button variant="link" {disabled} {onclick}>{action}</Button>{/if}
		</span>
	</div>
{/snippet}

<div class="kv-sub">
	<h3 class="kv-sub-title">{m.m_freevpn_group_connection()}</h3>
	{@render line(m.m_freevpn_server(), server, m.m_freevpn_pick_self(), () => windows.show('server', row.id), busy)}
	{#if row.masking}{@render line(m.m_freevpn_mask(), maskingText(row.masking), m.common_edit(), () => windows.show('masking', row.id), busy)}{/if}
	{@render line(m.m_freevpn_skip(), skipLabel(config.excludeColos, locale.current) || m.m_freevpn_skip_none(), m.common_edit(), () => windows.show('skip'))}
	{@render line(m.m_freevpn_via(), scanViaLabel(config.scanInterface, routes), m.common_edit(), () => windows.show('via'))}
	{#if row.adopted}
		<div class="kv-links">
			<Button variant="link" disabled={busy} onclick={() => windows.show('release', row.id)}>{m.m_freevpn_release()}</Button>
		</div>
	{/if}
</div>

{#if plan || row.addressV4}
	<div class="kv-sub">
		<h3 class="kv-sub-title">{m.m_freevpn_group_cloudflare()}</h3>
		{#if plan}
			{@render line(m.m_freevpn_plan(), plan, m.m_freevpn_license_enter(), row.account?.hasToken ? () => windows.show('license', row.id) : undefined, busy)}
		{/if}
		{#if row.addressV4}{@render line(m.m_freevpn_address(), row.addressV4)}{/if}
		{#if registered}{@render line(m.m_freevpn_registered(), registered)}{/if}
		{#if plan}<p class="kv-muted kept">{m.m_freevpn_account_kept_hint()}</p>{/if}
	</div>
{/if}

{#if onadd}
	<div class="kv-sub">
		<h3 class="kv-sub-title">{m.m_freevpn_group_another()}</h3>
		<div class="kv-links">
			<Button variant="link" disabled={busy} onclick={onadd}>{m.m_freevpn_add_second()}</Button>
		</div>
	</div>
{/if}

<style>
	.kept {
		margin: 10px 0 0;
	}
</style>
