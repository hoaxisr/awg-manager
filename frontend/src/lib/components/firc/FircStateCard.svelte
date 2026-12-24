<script lang="ts" module>
	export type FircStateCardAction = 'install' | 'upgrade' | 'keep-firc' | 'keep-singbox';
</script>

<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, Card } from '$lib/components/ui';
	import { AlertTriangle } from 'lucide-svelte';
	import { packageErrorText } from '$lib/utils/packageError';
	import type { FircStatus } from '$lib/types/firc';

	interface Props {
		/** absent — пакета нет; unsupported — версия ниже минимальной или firc не из пакета; conflict — принятый firc рядом с работающим sing-box. */
		kind: 'absent' | 'unsupported' | 'conflict';
		status: FircStatus;
		busy?: boolean;
		onaction: (action: FircStateCardAction) => void | Promise<void>;
	}

	let { kind, status, busy = false, onaction }: Props = $props();

	const locked = $derived(busy || status.op.busy);
	const opLabel = $derived(
		status.op.busyAction === 'upgrade'
			? m.firc_runtime_upgrading()
			: status.op.busyAction === 'uninstall'
				? m.firc_runtime_removing()
				: m.firc_runtime_installing(),
	);
</script>

<Card>
	<div class="state-card">
		{#if kind === 'absent'}
			<div class="state-title">{m.firc_pkg_absent_title()}</div>
			<p class="state-text">{m.firc_pkg_absent_text()}</p>
		{:else if kind === 'unsupported'}
			<div class="state-title state-warn"><AlertTriangle size={16} />{m.firc_pkg_state_unsupported()}</div>
			<p class="state-text">
				{status.version
					? m.firc_pkg_unsupported({ version: status.version, min: status.minVersion })
					: m.firc_pkg_unsupported_binary({ reason: status.reason ?? '', min: status.minVersion })}
			</p>
			{#if status.running}<p class="state-text state-muted">{m.firc_pkg_unsupported_stop_note()}</p>{/if}
		{:else}
			<div class="state-title state-warn"><AlertTriangle size={16} />{m.firc_pkg_conflict_title()}</div>
			<p class="state-text">{m.firc_pkg_conflict_text()}</p>
		{/if}

		{#if status.op.busy}
			<progress class="op-progress" max="1" value={status.op.progress} aria-label={opLabel}></progress>
		{/if}
		{#if status.op.error}<p class="state-text state-error" role="alert">{packageErrorText(status.op.errorCode) ?? status.op.error}</p>{/if}

		<div class="state-actions">
			{#if kind === 'absent'}
				<Button size="sm" variant="primary" disabled={locked} onclick={() => onaction('install')}>{m.firc_runtime_install()}</Button>
			{:else if kind === 'unsupported'}
				{#if status.version}
					<Button size="sm" variant="primary" disabled={locked} onclick={() => onaction('upgrade')}>{m.firc_runtime_upgrade()}</Button>
				{/if}
			{:else}
				<Button size="sm" variant="primary" disabled={locked} onclick={() => onaction('keep-firc')}>{m.firc_pkg_keep_firc()}</Button>
				<Button size="sm" variant="secondary" disabled={locked} onclick={() => onaction('keep-singbox')}>{m.firc_pkg_keep_singbox()}</Button>
			{/if}
		</div>
	</div>
</Card>

<style>
	.state-card {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		font-size: var(--fs-sm, 0.8125rem);
		min-width: 0;
	}

	.state-title {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		font-weight: 600;
		color: var(--text-primary);
	}

	.state-warn {
		color: var(--warning, #e0af68);
	}

	.state-text {
		margin: 0;
		color: var(--text-secondary);
		overflow-wrap: anywhere;
	}

	.state-muted {
		color: var(--text-muted);
	}

	.state-error {
		color: var(--danger, #f7768e);
	}

	.state-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
	}

	.state-actions:empty {
		display: none;
	}
</style>
