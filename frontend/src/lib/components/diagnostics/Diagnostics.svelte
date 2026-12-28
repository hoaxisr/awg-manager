<!-- «Диагностика»: запуск, проверки роутера и туннелей, файл отчёта. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { getReport, runDiagnostics } from '$lib/api/diagnostics';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { diagnostics } from '$lib/stores/diagnostics.svelte';
	import { theme } from '$lib/stores/theme';
	import { downloadText } from '$lib/utils/download';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { formatDate } from '$lib/utils/format';
	import { Request } from '$lib/utils/request.svelte';
	import CheckTable from './CheckTable.svelte';

	onMount(() => diagnostics.watch());

	const starting = new Request();
	const fetching = new Request();
	const data = $derived(diagnostics.data);
	const running = $derived(starting.busy || data?.state === 'running');
	const at = $derived(new Date((data?.finishedAt ?? 0) * 1000));

	async function start(): Promise<void> {
		const client = {
			userAgent: navigator.userAgent,
			language: locale.current,
			viewport: `${innerWidth}x${innerHeight}`,
			theme: $theme.mode,
		};
		if (!(await starting.run(() => runDiagnostics({ client })))) notifyActionFailure(m.diag_start_failed(), starting.error);
	}

	async function download(): Promise<void> {
		const save = async () => downloadText(`awg-manager-report-${at.toLocaleDateString('sv')}.json`, JSON.stringify(await getReport(), null, 2));
		if (!(await fetching.run(save))) notifyActionFailure(m.diag_report_failed(), fetching.error);
	}
</script>

{#if !data}
	{#if diagnostics.error}
		<LoadError title={m.diag_load_error()} error={diagnostics.error} onretry={() => diagnostics.reload()} />
	{:else}
		<LoadingSpinner />
	{/if}
{:else}
	<div class="kv-actions">
		<Button variant="primary" loading={running} onclick={start}>{data.state === 'done' ? m.diag_again() : m.diag_run()}</Button>
		{#if data.state === 'done'}
			<Button loading={fetching.busy} onclick={download}>{m.diag_report()}</Button>
			<span class="kv-muted">{m.diag_finished({ time: formatDate(at.toISOString()) })}</span>
		{/if}
	</div>
	<p class="kv-desc about">{m.diag_report_about()}</p>

	{#each data.groups as { tunnel, checks } (tunnel?.id ?? '')}
		<section class="kv-section">
			<h2 class="kv-title">{tunnel ? m.diag_tunnel({ name: tunnel.name }) : m.diag_router()}</h2>
			{#if checks}
				<CheckTable {checks} />
			{:else}
				<p class="kv-desc">{m.diag_checking()}</p>
			{/if}
		</section>
	{/each}
{/if}

<style>
	.about {
		max-width: 760px;
		margin: 10px 0 24px;
	}
</style>
