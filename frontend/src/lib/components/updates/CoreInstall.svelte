<!-- Строка «Обновление»: что вышло, проверка, установка с ходом, отказ и прерванная установка. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { ApiError } from '$lib/api/core';
	import type { Operation } from '$lib/api/coreModules';
	import { checkUpdate, installUpdate, type CoreOperation, type CoreUpdate } from '$lib/api/coreUpdate';
	import { onStream } from '$lib/api/events';
	import { LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Badge, Button, KvRow } from '$lib/components/ui';
	import Meter from '$lib/components/ui/Meter.svelte';
	import RouterCommand from '$lib/components/ui/RouterCommand.svelte';
	import { m } from '$lib/i18n';
	import { coreUpdate } from '$lib/stores/coreUpdate';
	import { formatBytes, formatRelativeTime } from '$lib/utils/format';
	import { Request } from '$lib/utils/request.svelte';
	import { serverNow } from '$lib/utils/serverClock';
	import { coreFailure, type CoreFailed } from './coreFailure';
	import { progressLine, updateRow } from './coreView';

	interface Props {
		u: CoreUpdate;
		/** Что сейчас делают с компонентами. */
		operation?: Operation['kind'];
		/** Список компонентов не получен. */
		unlisted?: boolean;
	}

	let { u, operation, unlisted = false }: Props = $props();

	onMount(() =>
		onStream('update:progress', (p) => coreUpdate.patch((d) => ({ ...d, operation: p as CoreOperation }))),
	);

	const checks = new Request();
	const installs = new Request();
	/** Что просили поставить: отказ на нажатие версии не называет. */
	let asked = $state('');

	function check(): void {
		void checks.run(() => checkUpdate());
	}

	function install(version: string): void {
		asked = version;
		// Перечитать при любом исходе: ядро заново проверило репозиторий.
		void installs.run(async () => {
			try {
				await installUpdate(version);
			} finally {
				await coreUpdate.refetch();
			}
		});
	}

	const refused = $derived(installs.error instanceof ApiError ? installs.error : null);
	const conflict = $derived(refused?.code === 'conflict');

	// Пошла установка или кончилась чужая операция — прежний отказ уже ни о чём.
	$effect(() => {
		if (u.operation) installs.error = null;
	});
	$effect(() => {
		void operation;
		untrack(() => {
			if (conflict) installs.error = null;
		});
	});

	const failed = $derived.by((): CoreFailed | null => {
		if (u.operation) return null;
		let f: CoreFailed | null = null;
		// `stale` и `conflict` — не «не установлено»: перечитанное состояние говорит само.
		if (refused && !conflict && refused.code !== 'stale') {
			const { need, have } = (refused.details ?? {}) as { need?: number; have?: number };
			f = { version: asked, stage: 'download', code: refused.code, message: refused.message, need, have };
		} else if (u.lastResult && !u.lastResult.ok) f = u.lastResult;
		if (!f) return null;
		// Проверка нашла другое или ничего: повторять эту версию нечем.
		const gone = u.latest ? u.latest.version !== f.version : u.checkedAt !== undefined && !u.checkError && !u.checking;
		return gone ? null : f;
	});
	const failure = $derived(failed && coreFailure(failed, Boolean(u.incomplete)));

	const row = $derived(
		updateRow(u, {
			size: (bytes) => formatBytes(bytes, 1),
			ago: (sec) => formatRelativeTime(new Date(sec * 1000), serverNow()),
		}),
	);
	const version = $derived(failed?.version ?? (installs.busy ? asked : u.latest?.version));
	const componentsBusy = $derived(conflict || (operation !== undefined && operation !== 'core'));
</script>

<KvRow label={m.update_row()}>
	{#if u.operation}
		<span>{progressLine(u.operation)}</span>
	{:else if failed}
		<Badge state="err">{m.update_not_installed()}</Badge>
		<span>{failed.version}</span>
	{:else}
		{#if row.state === 'checking'}<LoadingSpinner size="sm" />{/if}
		{#if row.badge}<Badge state={row.badge.tone}>{row.badge.text}</Badge>{/if}
		<span>{row.text}</span>
		{#if row.link}
			<a class="kv-link" href={row.link} target="_blank" rel="noopener noreferrer">{m.update_whats_new()}</a>
		{/if}
	{/if}
</KvRow>

{#if u.operation}
	{#if u.operation.step === 'download' && u.operation.total > 0}
		<div class="meter"><Meter share={u.operation.done / u.operation.total} height={4} /></div>
	{/if}
{:else}
	{#if failure}
		<div class="kv-plate plate" role="alert">
			<b>{failure.title}</b>
			{#if failure.body}<span>{failure.body}</span>{/if}
			{#if failure.technical}
				<!-- Без переносов в разметке: pre-wrap показал бы их перед текстом. -->
				<details><summary>{m.failure_details()}</summary>{failure.technical}</details>
			{/if}
		</div>
	{/if}
	{#if u.incomplete}
		<div class="kv-plate plate" role="alert">
			<b>{m.update_incomplete()}</b>
			{#if u.latest}
				<span>{m.update_incomplete_retry()}</span>
			{:else if !u.checking}
				<span>{m.update_incomplete_command()}</span>
				<RouterCommand command="opkg install --force-reinstall awgm" />
				<span>{m.update_incomplete_warning()}</span>
			{/if}
		</div>
	{/if}
	<div class="kv-actions">
		{#if version}
			<Button
				variant="primary"
				size="md"
				loading={installs.busy}
				disabled={u.checking || operation !== undefined}
				onclick={() => install(version)}>{failed ? m.common_retry() : m.update_to({ version })}</Button
			>
		{/if}
		{#if !failed || unlisted}
			<Button variant="secondary" size="md" loading={checks.busy} disabled={u.checking || installs.busy} onclick={check}>
				{m.update_check()}
			</Button>
		{/if}
	</div>
	{#if version && componentsBusy}<p class="held">{m.update_busy()}</p>{/if}
	<SaveError title={m.failure_not_done()} error={checks.error ?? (refused ? null : installs.error)} />
{/if}

<style>
	a {
		white-space: nowrap;
	}

	.meter {
		max-width: 480px;
		margin-top: 6px;
	}

	.plate {
		max-width: 720px;
	}

	details {
		font-size: 12px;
		white-space: pre-wrap;
	}

	summary {
		cursor: pointer;
	}

	.held {
		margin: 8px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	@media (max-width: 640px) {
		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
