<!-- Подтверждение нового адреса панели. Открыта без входа: сессия осталась на прежнем адресе. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { ApiError } from '$lib/api/core';
	import { confirmListen } from '$lib/api/listen';
	import { GateCard } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { clockText, secondsUntil } from '$lib/utils/countdown.svelte';
	import { listenErrorText } from '$lib/utils/listenError';
	import { readConfirmHash, type ConfirmLink } from '$lib/utils/panelAddress';
	import { Request } from '$lib/utils/request.svelte';

	/** Сколько ядро ждёт подтверждения — от него полоса. */
	const WAIT_SEC = 60;

	let link = $state.raw<ConfirmLink | null>(null);
	let refused = $state(false);
	const send = new Request();
	const wait = secondsUntil(() => link?.until ?? 0);

	const view = $derived.by(() => {
		if (!link) return null;
		if (!link.token || !link.until) return 'broken';
		return refused || wait.left === 0 ? 'late' : 'ready';
	});

	onMount(() => {
		link = readConfirmHash(location.hash);
		// Токен не должен оставаться в адресной строке и истории.
		history.replaceState(history.state, '', location.pathname + location.search);
	});

	async function keep(token: string): Promise<void> {
		if (await send.run(() => confirmListen(token))) void goto('/', { replaceState: true });
		else if (send.error instanceof ApiError && send.error.status === 403) refused = true;
	}
</script>

{#snippet line(label: string, value: string, strong: boolean)}
	<div class="line"><span>{label}</span>{#if strong}<b>{value}</b>{:else}<span>{value}</span>{/if}</div>
{/snippet}

{#if view === 'ready'}
	<GateCard title={m.listen_ready_title()} subtitle={m.listen_ready_text()} width={420}>
		{@render line(m.listen_new(), location.host, true)}
		{#if link!.prev}{@render line(m.listen_prev(), link!.prev, false)}{/if}
		<div class="left">
			<p><span>{m.listen_returns()}</span><b>{clockText(wait.left)}</b></p>
			<div class="bar"><i style:width="{Math.min(100, (wait.left / WAIT_SEC) * 100)}%"></i></div>
		</div>
		{#if send.error}
			<p class="field-callout-warn" role="alert">{listenErrorText(send.error)}</p>
		{/if}
		<Button variant="primary" size="md" fullWidth loading={send.busy} onclick={() => void keep(link!.token)}>
			{m.listen_keep()}
		</Button>
	</GateCard>
{:else if view === 'late'}
	<GateCard title={m.listen_late_title()} subtitle={m.listen_late_text()} width={420}>
		{#if link!.prev}
			<div class="line column"><span>{m.listen_late_at()}</span><b>{link!.prev}</b></div>
			<Button variant="primary" size="md" fullWidth href="http://{link!.prev}/">{m.listen_open()}</Button>
		{/if}
	</GateCard>
{:else if view === 'broken'}
	<GateCard title={m.listen_broken_title()} subtitle={m.listen_broken_text()} width={420}>
		<Button variant="primary" size="md" fullWidth href="/">{m.listen_open()}</Button>
	</GateCard>
{/if}

<style>
	.line {
		display: flex;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: 12px;
		padding: 12px 0;
		border-top: 1px solid var(--color-border);
	}

	.line > span:first-child {
		color: var(--color-text-muted);
	}

	.column {
		flex-direction: column;
		margin-bottom: 12px;
	}

	.left {
		margin: 8px 0 20px;
	}

	.left p {
		display: flex;
		justify-content: space-between;
		margin: 0 0 6px;
		font-size: 0.875rem;
		font-variant-numeric: tabular-nums;
	}

	.bar {
		height: 4px;
		border-radius: var(--radius-pill);
		background: var(--color-bg-tertiary);
		overflow: hidden;
	}

	.bar i {
		display: block;
		height: 100%;
		background: var(--color-accent);
	}
</style>
