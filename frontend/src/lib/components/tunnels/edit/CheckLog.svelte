<!-- «Последние проверки» туннеля: журнал за два часа, новые сверху. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { checkNow, clearCheckLog, getCheckLog, type CheckEntry, type CheckEvent } from '$lib/api/tunnels';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Badge, Button, ConfirmModal } from '$lib/components/ui';
	import { Tailed } from '$lib/stores/tailed.svelte';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { formatLogTime } from '$lib/utils/format';
	import { Request } from '$lib/utils/request.svelte';
	import { m } from '$lib/i18n';
	import { checkRow } from './checkRow';

	interface Props {
		id: string;
		/** Проверка включена в записи, а не в форме: по ней ядро решает, проверять ли. */
		enabled: boolean;
	}

	let { id, enabled }: Props = $props();

	const PAGE = 20;

	const log = new Tailed<CheckEntry[], CheckEvent>(
		'pingcheck',
		async () => (await getCheckLog(id)).entries.reverse(),
		(old, { entry }) => (entry.id !== id || old.some((e) => e.n === entry.n) ? old : [entry, ...old]),
	);
	onMount(() => log.watch());

	let limit = $state(PAGE);
	let ask = $state(false);
	const checking = new Request();
	const clearing = new Request();

	const rows = $derived((log.data ?? []).slice(0, limit));

	async function check(): Promise<void> {
		if (!(await checking.run(() => checkNow(id)))) notifyActionFailure(m.tunnel_checks_now_failed(), checking.error);
	}

	async function clear(): Promise<void> {
		if (await clearing.run(() => clearCheckLog(id))) await log.reload();
		else notifyActionFailure(m.tunnel_checks_clear_failed(), clearing.error);
		ask = false;
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.tunnel_checks_title()}</h2>
	{#if !log.data}
		{#if log.error}
			<LoadError title={m.tunnel_checks_load_error()} error={log.error} onretry={() => log.reload()} />
		{:else}
			<LoadingSpinner />
		{/if}
	{:else}
		{#if rows.length}
			<table class="kv-table">
				<thead>
					<tr>
						<th>{m.logs_col_time()}</th>
						<th>{m.tunnel_checks_result()}</th>
						<th>{m.tunnel_checks_details()}</th>
					</tr>
				</thead>
				<tbody>
					{#each rows as entry (entry.n)}
						{@const row = checkRow(entry)}
						<tr>
							<td class="time">{formatLogTime(entry.at)}</td>
							<td><Badge state={row.state}>{row.result}</Badge></td>
							<td class="details">{row.details}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		{:else}
			<p class="kv-muted">{m.tunnel_checks_empty()}</p>
		{/if}
		<div class="kv-links">
			<Button variant="link" disabled={!enabled || checking.busy} onclick={() => void check()}>{m.tunnel_checks_now()}</Button>
			{#if log.data.length > limit}
				<Button variant="link" onclick={() => (limit += PAGE)}>{m.common_show_more()}</Button>
			{/if}
			<Button variant="link-danger" disabled={!rows.length} onclick={() => (ask = true)}>{m.common_clear()}</Button>
		</div>
	{/if}
</section>

<ConfirmModal
	open={ask}
	title={m.tunnel_checks_clear_title()}
	message={m.tunnel_checks_clear_text()}
	confirmLabel={m.common_clear()}
	busy={clearing.busy}
	onConfirm={clear}
	onClose={() => (ask = false)}
/>

<style>
	.time {
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}

	.details {
		width: 100%;
		overflow-wrap: anywhere;
	}
</style>
