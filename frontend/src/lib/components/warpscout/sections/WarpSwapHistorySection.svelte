<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import { countryFlag, formatTime, humanizeSwapReason, warpErrorMessage } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	let askClear = $state(false);
	let clearing = $state(false);

	const all = $derived(st.ws?.history ?? []);
	// Показываем последние 30; очистка удаляет все — в подтверждении полное число.
	const history = $derived(all.slice(0, 30));

	async function clear(): Promise<void> {
		clearing = true;
		try {
			await api.warpscoutClearHistory();
			notifications.success(m.warpscout_history_cleared_ok());
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			clearing = false;
			askClear = false;
		}
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.freevpn_history_title()}</h2>
	<p class="kv-desc">{m.freevpn_history_desc()}</p>

	{#if history.length === 0}
		<div class="kv-plate">{m.warpscout_no_swaps_yet()}</div>
	{:else}
		<div class="kv-links">
			<button type="button" class="kv-link" onclick={() => (askClear = true)}>{m.freevpn_history_clear()}</button>
		</div>
		<table class="swaps" aria-label={m.freevpn_history_title()}>
			<thead>
				<tr>
					<th>{m.freevpn_col_time()}</th>
					<th>{m.freevpn_col_profile()}</th>
					<th>{m.freevpn_col_swap()}</th>
					<th>{m.warpscout_col_location()}</th>
					<th>{m.freevpn_col_ping()}</th>
					<th>{m.freevpn_col_reason()}</th>
					<th>{m.freevpn_col_result()}</th>
				</tr>
			</thead>
			<tbody>
				{#each history as ev, i (`${ev.at}-${ev.profileId}-${i}`)}
					<tr>
						<td class="col-time">{formatTime(ev.at)}</td>
						<td class="col-profile">{ev.profileName || ev.profileId}</td>
						<td class="col-swap mono">{ev.oldEndpoint || '—'} → {ev.newEndpoint || '—'}</td>
						<td class="col-loc">
							{#if ev.colo || ev.loc}
								{ev.loc ? countryFlag(ev.loc) : ''} {ev.colo || ev.loc}
							{:else}
								—
							{/if}
						</td>
						<td class="col-ping">{ev.pingMs > 0 ? m.warpscout_ms({ ms: ev.pingMs }) : '—'}</td>
						<td class="col-reason" title={ev.reason || undefined}>{humanizeSwapReason(ev.reason)}</td>
						<td class="col-result">
							{#if ev.ok}
								<Badge state="ok" uppercase>{m.freevpn_swap_ok()}</Badge>
							{:else}
								<Badge state="err" uppercase title={ev.error || undefined}>{m.freevpn_swap_err()}</Badge>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	{/if}
</section>

<ConfirmModal
	open={askClear}
	title={m.warpscout_confirm_clear_history_title()}
	message={m.warpscout_confirm_clear_history_msg({ count: all.length })}
	secondary={m.warpscout_confirm_clear_history_sec()}
	confirmLabel={m.warpscout_clear_history_confirm()}
	variant="danger"
	busy={clearing}
	onConfirm={clear}
	onClose={() => (askClear = false)}
/>

<style>
	/* Вид таблицы — как у «Туннелей» (TunnelTable). */
	.swaps {
		width: 100%;
		margin-top: 12px;
		border-collapse: collapse;
		font-size: 14px;
		color: var(--color-text-primary);
	}
	th {
		padding: 8px 12px;
		text-align: left;
		font-size: 12px;
		font-weight: 500;
		color: var(--color-text-muted);
		background: var(--color-bg-tertiary);
		white-space: nowrap;
	}
	td {
		padding: 10px 12px;
		border-bottom: 1px solid var(--color-border);
		vertical-align: middle;
	}
	.col-time,
	.col-ping {
		white-space: nowrap;
	}
	.mono {
		font-family: var(--font-mono);
		font-size: 13px;
	}

	/* Телефон — две строки на запись: [время · профиль | итог], [было → стало | пинг]. */
	@media (max-width: 760px) {
		thead,
		.col-loc,
		.col-reason {
			display: none;
		}
		.swaps,
		tbody {
			display: block;
		}
		tbody tr {
			display: grid;
			grid-template-columns: auto minmax(0, 1fr) auto;
			grid-template-areas:
				'time profile result'
				'swap swap ping';
			align-items: center;
			column-gap: 8px;
			row-gap: 2px;
			padding: 8px 12px;
			border-bottom: 1px solid var(--color-border);
		}
		td {
			padding: 0;
			border: 0;
			min-width: 0;
		}
		.col-time {
			grid-area: time;
			font-size: 12px;
			color: var(--color-text-muted);
		}
		.col-profile {
			grid-area: profile;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.col-result {
			grid-area: result;
		}
		.col-swap {
			grid-area: swap;
			overflow-wrap: anywhere;
			font-size: 12px;
		}
		.col-ping {
			grid-area: ping;
			font-size: 12px;
			text-align: right;
		}
	}
</style>
