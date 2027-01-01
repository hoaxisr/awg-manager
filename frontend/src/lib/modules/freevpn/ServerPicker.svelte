<!-- «Выбор сервера»: поиск запускается при открытии, переключение — по строке. -->
<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import { locale, m } from '$lib/i18n';
	import { Button, SideDrawer } from '$lib/components/ui';
	import { notifyFailed } from './controls.svelte';
	import DrawerActions from './DrawerActions.svelte';
	import { apiErrorMessage, errorText } from './errors';
	import { OwnRun } from './ownRun.svelte';
	import type { WarpRow } from './rows';
	import { startScan, stopScan, switchServer } from './scanApi';
	import { serverRows, skippedText, type ServerRow } from './serverList';
	import type { FreeVpnState } from './state.svelte';

	interface Props {
		st: FreeVpnState;
		row: WarpRow;
		onclose: () => void;
	}

	let { st, row, onclose }: Props = $props();

	const run = untrack(
		() =>
			new OwnRun(st, 'scanner', {
				start: () =>
					startScan({
						filters: { protocol: 'awg', excludeColos: st.data?.config.excludeColos ?? [], adaptive: false },
						maxHits: 10,
						// С маскировкой самого подключения находки годятся ему без её смены.
						overrideAwg: st.masking.find((x) => x.id === row.id)?.awg,
					}),
				stop: stopScan,
			}),
	);
	let switching = $state('');

	const scan = $derived(run.status);
	const running = $derived(run.running);
	const skip = $derived(st.data?.config.excludeColos ?? []);
	const servers = $derived(scan && !scan.running ? serverRows(scan.hits, row.endpoint, locale.current) : []);
	/** Почему списка нет или он неполон. */
	const note = $derived.by(() => {
		if (run.error) return apiErrorMessage(run.error);
		if (running) return '';
		if (!scan) return run.runId ? m.m_freevpn_err_run_id_mismatch() : '';
		if (scan.errorCode) return errorText(scan.errorCode);
		if (scan.hits.length > 0) return '';
		return scan.stage === 'cancelled' ? m.m_freevpn_pick_stopped() : m.m_freevpn_pick_empty();
	});

	async function pick(server: ServerRow): Promise<void> {
		switching = server.endpoint;
		try {
			await switchServer(row.id, server.endpoint, server.colo);
			onclose();
		} catch (e) {
			notifyFailed(e);
		}
		// Отказ с неизвестным исходом тоже мог сменить сервер.
		void st.reload();
		await st.reloadTunnels();
		switching = '';
	}

	onMount(() => void run.start());
	onDestroy(run.close);
</script>

<SideDrawer open title={m.m_freevpn_pick_title()} onClose={onclose}>
	{#if running}
		<p role="status">{m.m_freevpn_pick_searching()}</p>
		<Button variant="link" disabled={!scan} onclick={run.stop}>{m.common_stop()}</Button>
	{:else}
		{#if note}<p role="status">{note}</p>{/if}
		{#if servers.length > 0}
			<p>{m.m_freevpn_pick_found({ count: servers.length })}</p>
			<table class="kv-table" aria-label={m.m_freevpn_pick_title()}>
				<tbody>
					{#each servers as s (s.endpoint)}
						<tr>
							<td>
								{s.place}
								<span class="kv-note">{s.endpoint}{s.noTelegram ? ` · ${m.m_freevpn_pick_no_tg()}` : ''}</span>
							</td>
							<td class="kv-num">{s.ping}</td>
							<td class="kv-act">
								{#if s.current}
									<span class="kv-muted">{m.m_freevpn_pick_now()}</span>
								{:else}
									<Button variant="link" disabled={switching !== ''} loading={switching === s.endpoint} onclick={() => pick(s)}>
										{m.m_freevpn_pick_switch()}
									</Button>
								{/if}
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		{/if}
		{#if skip.length > 0 && scan}
			<p class="kv-muted">{m.m_freevpn_pick_skipped({ count: skip.length, cities: skippedText(skip, locale.current) })}</p>
		{/if}
	{/if}
	{#snippet footer()}
		<DrawerActions>
			{#if !running}
				<Button variant="primary" size="md" disabled={switching !== ''} onclick={run.start}>{m.m_freevpn_pick_again()}</Button>
			{/if}
			<Button size="md" onclick={onclose}>{m.common_close()}</Button>
		</DrawerActions>
	{/snippet}
</SideDrawer>

<style>
	p {
		margin: 0 0 12px;
		font-size: 14px;
	}
	.kv-table {
		margin: 0 0 10px;
	}
	.kv-table td {
		padding-left: 0;
		padding-right: 8px;
	}
	.kv-note {
		overflow-wrap: anywhere;
	}
	.kv-num {
		white-space: nowrap;
	}
	@media (max-width: 760px) {
		.kv-table tbody tr {
			grid-template-columns: minmax(0, 1fr) auto auto;
		}
	}
</style>
