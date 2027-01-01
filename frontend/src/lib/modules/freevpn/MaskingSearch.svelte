<!-- «Подбор маскировки»: ход по потоку модуля, варианты — из состояния; выбранный пишется туннелю. -->
<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import { onStream } from '$lib/api/events';
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, SideDrawer } from '$lib/components/ui';
	import RadioRows from '$lib/components/ui/RadioRows.svelte';
	import DrawerActions from './DrawerActions.svelte';
	import { apiErrorMessage, errorText } from './errors';
	import { junkText, kindName } from './masking';
	import { FIND_JUNK_STREAM, saveMasking, startFindJunk, stopFindJunk, type FindJunkStatus } from './maskingApi';
	import { OwnRun } from './ownRun.svelte';
	import StateNotice from './StateNotice.svelte';
	import type { FreeVpnState } from './state.svelte';

	interface Props {
		st: FreeVpnState;
		tunnelId: string;
		onclose: () => void;
	}

	let { st, tunnelId, onclose }: Props = $props();

	const run = untrack(() => new OwnRun(st, 'findJunk', { start: startFindJunk, stop: stopFindJunk }));
	let streamed = $state.raw<FindJunkStatus | null>(null);
	let picked = $state(0);
	let saving = $state(false);
	let failed = $state.raw<unknown>(null);

	const status = $derived(run.status);
	const progress = $derived(streamed && streamed.runId === run.runId ? streamed : status);
	const sample = $derived(progress?.sample || status?.sample || 0);
	const attempts = $derived(run.running ? [] : (status?.attempts ?? []).filter((a) => !a.incomplete).sort((a, b) => b.working - a.working));
	const usable = $derived(attempts.filter((a) => a.working > 0));
	const chosen = $derived(usable.some((a) => a.attempt === picked) ? picked : (status?.best?.attempt ?? 0));

	/** Почему вариантов нет или они не все. */
	const note = $derived.by(() => {
		if (run.error) {
			// Свободного ключа нет: подбор ключом подключения прервал бы его связь.
			return run.error instanceof ApiError && run.error.code === 'freevpn.key_in_use' ? m.m_freevpn_junk_no_key() : apiErrorMessage(run.error);
		}
		if (run.running) return '';
		if (!status) return run.runId ? m.m_freevpn_err_run_id_mismatch() : '';
		if (status.errorCode) return errorText(status.errorCode);
		if (attempts.length === 0) return m.m_freevpn_junk_stopped();
		return usable.length === 0 ? m.m_freevpn_junk_none() : '';
	});

	function again(): void {
		picked = 0;
		failed = null;
		void run.start();
	}

	async function apply(): Promise<void> {
		saving = true;
		failed = null;
		try {
			await saveMasking(tunnelId, { runId: run.runId, attempt: chosen });
			onclose();
			void st.reload();
			void st.reloadTunnels();
		} catch (e) {
			failed = e;
		} finally {
			saving = false;
		}
	}

	const off = onStream(FIND_JUNK_STREAM, (data) => (streamed = data as FindJunkStatus));
	onMount(again);
	onDestroy(() => {
		off();
		run.close();
	});
</script>

<SideDrawer open title={m.m_freevpn_junk_title()} onClose={onclose}>
	<p>{sample ? m.m_freevpn_junk_desc_count({ count: sample }) : m.m_freevpn_junk_desc()}</p>
	{#if run.running}
		<p role="status">
			{progress && progress.attempt > 0 ? m.m_freevpn_junk_progress({ attempt: progress.attempt, max: progress.maxAttempts }) : m.m_freevpn_junk_preparing()}
		</p>
		<Button variant="link" disabled={!status} onclick={run.stop}>{m.common_stop()}</Button>
	{:else}
		{#if note}<p role="status">{note}</p>{/if}
		{#if attempts.length > 0}
			<p><b>{m.m_freevpn_junk_done({ count: attempts.length })}</b> {m.m_freevpn_junk_answered()}</p>
			<RadioRows
				label={m.m_freevpn_junk_title()}
				value={chosen}
				disabled={saving}
				rows={attempts.map((a) => ({
					value: a.attempt,
					label: kindName(a.awg.signatureProfile),
					note: junkText(a.awg),
					side: a.working === 0 ? m.m_freevpn_junk_silent() : m.m_freevpn_junk_score({ working: a.working, total: a.total }),
					disabled: a.working === 0,
				}))}
				onchange={(v) => (picked = v)}
			/>
			{#if usable.length > 1}<p class="kv-muted">{m.m_freevpn_junk_best()}</p>{/if}
		{/if}
		{#if failed}<StateNotice tone="error" alert>{apiErrorMessage(failed)}</StateNotice>{/if}
	{/if}
	{#snippet footer()}
		<DrawerActions>
			{#if !run.running}
				{#if usable.length > 0}
					<Button variant="primary" size="md" loading={saving} disabled={!chosen} onclick={apply}>{m.common_apply()}</Button>
				{:else}
					<Button variant="primary" size="md" onclick={again}>{m.m_freevpn_junk_again()}</Button>
				{/if}
			{/if}
			<Button size="md" disabled={saving} onclick={onclose}>{m.common_cancel()}</Button>
		</DrawerActions>
	{/snippet}
</SideDrawer>

<style>
	p {
		margin: 0 0 12px;
		font-size: 14px;
	}
</style>
