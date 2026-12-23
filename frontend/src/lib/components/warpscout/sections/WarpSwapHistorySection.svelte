<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import { countryFlag, formatTime, humanizeSwapReason, warpCause } from '../warpscoutUi';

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
			notifyActionFailure(m.freevpn_fail_history(), warpCause(e));
		} finally {
			clearing = false;
			askClear = false;
		}
	}
</script>

<section class="kv-section">
	<div class="title-row">
		<h2 class="kv-title">{m.freevpn_history_title()}</h2>
		{#if all.length > 0}<Badge variant="muted" size="xs">{all.length}</Badge>{/if}
	</div>
	<p class="kv-desc">{m.freevpn_history_desc()}</p>

	{#if history.length === 0}
		<div class="kv-plate">{m.warpscout_no_swaps_yet()}</div>
	{:else}
		<div class="kv-links">
			<button type="button" class="kv-link" onclick={() => (askClear = true)}>{m.freevpn_history_clear()}</button>
		</div>
		<table class="kv-table" aria-label={m.freevpn_history_title()}>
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
						<td class="col-reason" title={ev.reason || undefined}>
							{humanizeSwapReason(ev.reason)}
							{#if !ev.ok && ev.error}
								<span class="swap-error">{humanizeSwapReason(ev.error)}</span>
							{/if}
						</td>
						<td class="col-result">
							{#if ev.ok}
								<Badge state="ok">{m.freevpn_swap_ok()}</Badge>
							{:else}
								<Badge state="err" title={ev.error || undefined}>{m.freevpn_swap_err()}</Badge>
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
	.title-row {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.col-time,
	.col-ping {
		white-space: nowrap;
	}
	.mono {
		font-family: var(--font-mono);
		font-size: 13px;
	}
	.swap-error {
		display: block;
		font-size: 12px;
		color: var(--color-error);
	}

	/* Телефон: [время · профиль | итог], [было → стало | пинг], [причина и ошибка]. */
	@media (max-width: 760px) {
		.col-loc {
			display: none;
		}
		tbody tr {
			grid-template-columns: auto minmax(0, 1fr) auto;
			grid-template-areas:
				'time profile result'
				'swap swap ping'
				'reason reason reason';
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
		.col-reason {
			grid-area: reason;
			font-size: 12px;
			color: var(--color-text-muted);
		}
	}
</style>
