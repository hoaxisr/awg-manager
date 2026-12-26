<!-- Дополнительные настройки подключения. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { formatLocale, m } from '$lib/i18n';
	import type { WarpRow } from './view';

	interface Props {
		row: WarpRow;
		/** Пропускаемые серверы (`skipLabel`). */
		skip: string;
		busy: boolean;
		onskip: () => void;
		/** Нет — подключений уже несколько, новое добавляют кнопкой над таблицей. */
		onadd?: () => void;
	}

	let { row, skip, busy, onskip, onadd }: Props = $props();

	const registered = $derived(
		row.account?.createdAtUnix
			? new Date(row.account.createdAtUnix * 1000).toLocaleDateString(formatLocale(), { dateStyle: 'long' })
			: '',
	);
</script>

<div class="kv-sub">
	<h3 class="kv-sub-title">{m.m_freevpn_group_connection()}</h3>
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_skip()}</span>
		<span class="kv-value">
			{skip || m.m_freevpn_skip_none()}
			<Button variant="link" onclick={onskip}>{m.common_edit()}</Button>
		</span>
	</div>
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
