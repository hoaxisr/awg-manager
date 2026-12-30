<!-- Под шапкой сервера: почему он не в порядке, чем это чинится и что вышло. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { Button } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { failureText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { applyServer } from './api';
	import DeleteServerModal from './DeleteServerModal.svelte';
	import type { ServerDraft } from './draft.svelte';
	import { droppedLine, leftLine } from './report';
	import { serverReason } from './serverState';
	import type { Applied, ServerView } from './types';

	let { server, draft, reread }: { server: ServerView; draft: ServerDraft; reread: () => Promise<void> } = $props();

	const request = new Request();
	let report = $state.raw<Applied>();
	let deleting = $state(false);

	const missing = $derived(server.state === 'missing');
	/** Без ключа сервера выданные файлы не заработали бы: восстанавливать нечего. */
	const noKey = $derived(
		(missing && server.restorable === false) ||
			(request.error instanceof ApiError && request.error.code === 'awgserver.no_private_key'),
	);
	const failed = $derived(request.error && !noKey ? failureText(m.m_awgserver_apply_failed(), request.error) : undefined);

	async function apply() {
		report = undefined;
		await request.run(async () => {
			const done = await applyServer(server.id);
			if (done.dropped.length || done.left.length) report = done;
			else notifications.success(m.m_awgserver_applied());
			await reread();
		});
	}
</script>

{#snippet lines(title: string, items: string[])}
	<p class="title">{title}</p>
	<ul>
		{#each items as item, i (i)}
			<li>{item}</li>
		{/each}
	</ul>
{/snippet}

{#if missing || server.state === 'mismatch'}
	<Plate tone={missing ? 'error' : 'warn'}>
		<div class="state">
			<div class="words">
				<p class="title">{missing ? m.m_awgserver_missing_title() : m.m_awgserver_mismatch_title()}</p>
				<p>{noKey ? m.m_awgserver_no_key() : missing ? m.m_awgserver_missing_text() : m.m_awgserver_mismatch_text()}</p>
				{#if failed}<p role="alert">{failed}</p>{/if}
			</div>
			<div class="actions">
				{#if !noKey}
					<Button size="md" variant="primary" disabled={request.busy} onclick={() => void apply()}>
						{missing ? m.m_awgserver_restore() : m.m_awgserver_apply()}
					</Button>
				{/if}
				{#if missing}
					<Button size="md" variant="danger" onclick={() => (deleting = true)}>{m.common_delete()}</Button>
				{/if}
			</div>
		</div>
	</Plate>
{:else if server.state === 'unknown'}
	<Plate tone="warn">
		<p class="title">{m.m_awgserver_unknown_title()}</p>
		<p>{serverReason(server.reason) ?? m.m_awgserver_unknown_text()}</p>
	</Plate>
{/if}

{#if report}
	<Plate>
		{#if report.dropped.length}{@render lines(m.m_awgserver_dropped_title(), report.dropped.map(droppedLine))}{/if}
		{#if report.left.length}
			{@render lines(m.m_awgserver_left_title(), report.left.map(leftLine))}
			<p class="hint">{m.m_awgserver_left_hint()}</p>
		{/if}
		<Button size="sm" onclick={() => (report = undefined)}>{m.common_close()}</Button>
	</Plate>
{/if}

<DeleteServerModal open={deleting} {server} {draft} onclose={() => (deleting = false)} />

<style>
	p {
		margin: 0 0 4px;
	}

	ul {
		margin: 0 0 12px;
		padding-left: 18px;
	}

	.title {
		font-weight: 500;
	}

	.hint {
		color: var(--color-text-secondary);
	}

	.state {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 12px 16px;
	}

	.words {
		flex: 1 1 320px;
		min-width: 0;
	}

	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 12px;
	}
</style>
