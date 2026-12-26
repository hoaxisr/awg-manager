<!-- Дополнительные настройки подключения. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { formatLocale, m } from '$lib/i18n';
	import type { WarpRow } from './view';

	interface Props {
		row: WarpRow;
		/** Пропускаемые серверы (`skipLabel`). */
		skip: string;
		/** Через что ищется сервер (`scanViaLabel`). */
		via: string;
		busy: boolean;
		onskip: () => void;
		onvia: () => void;
		/** Нет — подключений уже несколько, новое добавляют кнопкой над таблицей. */
		onadd?: () => void;
	}

	let { row, skip, via, busy, onskip, onvia, onadd }: Props = $props();

	const registered = $derived(
		row.account?.createdAtUnix
			? new Date(row.account.createdAtUnix * 1000).toLocaleDateString(formatLocale(), { dateStyle: 'long' })
			: '',
	);
</script>

{#snippet setting(label: string, value: string, onedit: () => void)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value">
			{value}
			<Button variant="link" onclick={onedit}>{m.common_edit()}</Button>
		</span>
	</div>
{/snippet}

<div class="kv-sub">
	<h3 class="kv-sub-title">{m.m_freevpn_group_connection()}</h3>
	{@render setting(m.m_freevpn_skip(), skip || m.m_freevpn_skip_none(), onskip)}
	{@render setting(m.m_freevpn_via(), via, onvia)}
</div>

{#if row.addressV4 || registered}
	<div class="kv-sub">
		<h3 class="kv-sub-title">{m.m_freevpn_group_account()}</h3>
		{#if row.addressV4}
			<div class="kv-row">
				<span class="kv-label">{m.m_freevpn_address()}</span>
				<span class="kv-value">{row.addressV4}</span>
			</div>
		{/if}
		{#if registered}
			<div class="kv-row">
				<span class="kv-label">{m.m_freevpn_registered()}</span>
				<span class="kv-value">{registered}</span>
			</div>
		{/if}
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
