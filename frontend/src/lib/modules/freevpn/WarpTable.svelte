<!-- Несколько подключений WARP. Имя открывает подробный вид. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, StatusDot, Toggle } from '$lib/components/ui';
	import { formatDate } from '$lib/utils/format';
	import { cityName, placeLabel } from './places';
	import { STATUS } from './status';
	import type { WarpRow } from './view';

	interface Props {
		rows: WarpRow[];
		locale: string;
		/** Подключение, чей выключатель ждёт ответа. */
		toggling: string | null;
		busy: boolean;
		ontoggle: (id: string, on: boolean) => void;
		onopen: (id: string) => void;
		onadd: () => void;
	}

	let { rows, locale, toggling, busy, ontoggle, onopen, onadd }: Props = $props();

	const server = (row: WarpRow) => cityName(row.colo, locale) || placeLabel(row.colo, row.loc, locale) || row.endpoint;
</script>

<div class="kv-actions">
	<Button size="md" disabled={busy} onclick={onadd}>{m.m_freevpn_add()}</Button>
</div>
<table class="kv-table" aria-label="Cloudflare WARP">
	<thead>
		<tr>
			<th>{m.m_freevpn_col_connection()}</th>
			<th>{m.m_freevpn_col_state()}</th>
			<th>{m.m_freevpn_server()}</th>
			<th>{m.m_freevpn_last_contact()}</th>
		</tr>
	</thead>
	<tbody>
		{#each rows as row (row.id)}
			{@const status = STATUS[row.status]}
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
						<button type="button" class="kv-link" onclick={() => onopen(row.id)}>{row.name}</button>
					</div>
				</td>
				<td title={row.reason || undefined}>
					<span class="state"><StatusDot variant={status.dot} />{status.text()}</span>
				</td>
				<td>{server(row)}</td>
				<td>
					<span class="phone-label kv-muted">{m.m_freevpn_last_contact()}:</span>
					{row.handshake === null ? m.m_freevpn_no_contact() : formatDate(new Date(row.handshake * 1000).toISOString())}
				</td>
			</tr>
		{/each}
	</tbody>
</table>

<style>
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
	.kv-link {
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
