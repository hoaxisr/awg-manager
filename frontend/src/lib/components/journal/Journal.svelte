<!-- «Журнал»: отбор, пауза, файл, очистка и таблица записей. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { version } from '$app/environment';
	import { clearLogs, type LogEntry, type LogLevel } from '$lib/api/logs';
	import { EmptyState, LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, ConfirmModal, Dropdown, Input } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { logs } from '$lib/stores/logs.svelte';
	import { modules } from '$lib/stores/modules';
	import { tunnels } from '$lib/stores/tunnels';
	import { downloadText } from '$lib/utils/download';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { pick, sources, toFile, toRow } from './journal';
	import JournalTable from './JournalTable.svelte';

	/** Строк за раз: тысячи строк таблицы телефон рисует секунды. */
	const PAGE = 200;

	onMount(() => logs.watch());

	let query = $state('');
	let source = $state('');
	let level = $state<LogLevel>('I');
	let limit = $state(PAGE);
	/** Записи на момент паузы; `null` — журнал идёт. */
	let frozen = $state.raw<LogEntry[] | null>(null);
	let ask = $state(false);
	const clearing = new Request();

	const live = $derived(logs.data?.entries);
	const entries = $derived(frozen ?? live);
	const fresh = $derived(frozen && live ? live.filter((e) => e.id > (frozen?.[0]?.id ?? 0)).length : 0);
	const names = $derived({
		tunnels: new Map($tunnels.data?.map((t) => [t.id, t.name])),
		modules: new Map($modules.data?.map((r) => [r.name, r.title[locale.current]])),
	});
	const rows = $derived((entries ?? []).map((e) => toRow(e, names)));
	const found = $derived(pick(rows, { query, source, level }));

	const levels = $derived([
		{ value: 'I' as const, label: m.logs_level_all() },
		{ value: 'W' as const, label: m.logs_level_warn() },
		{ value: 'E' as const, label: m.logs_level_error() },
	]);

	function download(): void {
		const day = new Date().toLocaleDateString('sv');
		downloadText(`awg-manager-log-${day}.txt`, `AWG Manager ${version}\n${toFile(entries ?? [])}`);
	}

	async function clear(): Promise<void> {
		if (await clearing.run(clearLogs)) frozen = null;
		else notifyActionFailure(m.logs_clear_failed(), clearing.error);
		ask = false;
	}
</script>

{#if !entries}
	{#if logs.error}
		<LoadError title={m.logs_load_error()} error={logs.error} onretry={() => logs.reload()} />
	{:else}
		<LoadingSpinner />
	{/if}
{:else}
	<div class="filters">
		<Input type="search" placeholder={m.logs_search()} ariaLabel={m.logs_search()} bind:value={query} fullWidth />
		<Dropdown label={m.logs_source()} bind:value={source} options={[{ value: '', label: m.logs_source_all() }, ...sources(rows)]} fullWidth />
		<Dropdown label={m.logs_level()} bind:value={level} options={levels} fullWidth />
	</div>
	<div class="kv-links">
		<Button variant="link" onclick={() => (frozen = frozen ? null : entries)}>{frozen ? m.logs_resume() : m.logs_pause()}</Button>
		<Button variant="link" disabled={entries.length === 0} onclick={download}>{m.logs_download()}</Button>
		{#if fresh > 0}<span class="kv-muted">{m.logs_new({ count: fresh })}</span>{/if}
		<Button variant="link-danger" disabled={entries.length === 0} onclick={() => (ask = true)}>{m.common_clear()}</Button>
	</div>

	{#if found.length}
		<JournalTable rows={found.slice(0, limit)} />
		{#if found.length > limit}
			<div class="kv-links"><Button variant="link" onclick={() => (limit += PAGE)}>{m.logs_more()}</Button></div>
		{/if}
	{:else}
		<EmptyState title={entries.length ? m.logs_not_found() : m.logs_empty()} />
	{/if}
{/if}

<ConfirmModal
	open={ask}
	title={m.logs_clear_title()}
	message={m.logs_clear_text()}
	confirmLabel={m.common_clear()}
	busy={clearing.busy}
	onConfirm={clear}
	onClose={() => (ask = false)}
/>

<style>
	.filters {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
		align-items: end;
		gap: 12px;
		max-width: 760px;
	}
</style>
