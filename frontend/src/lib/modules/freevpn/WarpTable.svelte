<!-- Несколько подключений WARP. Имя открывает подробный вид. -->
<script lang="ts">
	import type { L10n } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { Button, StatusDot, Toggle } from '$lib/components/ui';
	import { DOT } from '$lib/components/ui/tones';
	import { latencyText } from '$lib/utils/latencyText';
	import type { CheckEntry } from './api';
	import ChecksStrip from '$lib/components/tunnels/ChecksStrip.svelte';
	import { outage } from './outage';
	import { cityName } from './places';
	import { contactText, unchecked, type VpnRow } from './rows';
	import Reason from './Reason.svelte';

	interface Props {
		rows: VpnRow[];
		/** Последние проверки по туннелям. */
		checks: Record<string, CheckEntry[]>;
		locale: keyof L10n;
		/** Подключение, чей выключатель ждёт ответа. */
		toggling: string | null;
		busy: boolean;
		ontoggle: (id: string, on: boolean) => void;
		onopen: (id: string) => void;
		onadd: () => void;
	}

	let { rows, checks, locale, toggling, busy, ontoggle, onopen, onadd }: Props = $props();

	const server = (row: VpnRow) => cityName(row.colo, locale) || row.colo || row.endpoint;
</script>

<div class="kv-actions add">
	<Button size="md" disabled={busy} onclick={onadd}>{m.m_freevpn_add()}</Button>
</div>
<table class="kv-table" aria-label="Cloudflare WARP">
	<thead>
		<tr>
			<th>{m.m_freevpn_col_connection()}</th>
			<th>{m.m_freevpn_col_state()}</th>
			<th>{m.m_freevpn_col_checks()}</th>
			<th>{m.m_freevpn_server()}</th>
			<th>{m.m_freevpn_last_contact()}</th>
		</tr>
	</thead>
	<tbody>
		{#each rows as row (row.id)}
			{@const trouble = outage(row, locale)}
			{@const latency = row.status.code === 'working' ? latencyText(row.check) : ''}
			<tr>
				<td>
					<div class="name">
						<Toggle
							size="sm"
							spinner="overlay"
							checked={row.enabled}
							loading={toggling === row.id}
							disabled={toggling !== null}
							controlled
							ariaLabel={m.m_freevpn_enabled({ name: row.name })}
							onchange={(on) => ontoggle(row.id, on)}
						/>
						<Button variant="link" onclick={() => onopen(row.id)}>{row.name}</Button>
					</div>
				</td>
				<td>
					<span class="state"><StatusDot variant={DOT[row.status.tone]} />{[row.status.text[locale], latency].filter(Boolean).join(', ')}</span>
					{#if row.status.code === 'error'}<div class="why"><Reason reason={row.reason} /></div>{/if}
					{#if row.status.code === 'paused'}<div class="why">{m.m_freevpn_paused({ vpn: row.vpn })}</div>{/if}
					{#if trouble}<div class="why">{trouble.title}</div>{/if}
				</td>
				<td>{#if !unchecked(row)}<ChecksStrip entries={checks[row.id] ?? []} {locale} compact />{/if}</td>
				<td>{server(row)}</td>
				<td>
					<span class="phone-label kv-muted">{m.m_freevpn_last_contact()}:</span>
					{contactText(row.handshake)}
				</td>
			</tr>
		{/each}
	</tbody>
</table>

<style>
	.add {
		margin-top: 16px;
	}
	/* Длинное пояснение состояния не сжимает имя до обрывков слов. */
	th:first-child {
		width: 25%;
	}
	.name,
	.state {
		display: flex;
		align-items: center;
		gap: 10px;
		min-width: 0;
	}
	.state {
		gap: 8px;
	}
	.why {
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-secondary);
	}
	td :global(.kv-link) {
		min-width: 0;
		text-align: left;
		overflow-wrap: anywhere;
	}
	.phone-label {
		display: none;
	}
	/* Порог общий с .kv-table: строка становится блоком. */
	@media (max-width: 760px) {
		.phone-label {
			display: inline;
		}
	}
</style>
