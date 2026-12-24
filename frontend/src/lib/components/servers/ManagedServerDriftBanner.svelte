<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { Button } from '$lib/components/ui';
	import { api } from '$lib/api/client';
	import { notifyActionFailure } from '$lib/utils/failure';
	import type { ManagedServerDriftResponse, RestoreOutcome } from '$lib/types';

	let drift = $state<ManagedServerDriftResponse['drift']>([]);
	let restoring = $state(false);
	let lastResult = $state<RestoreOutcome[] | null>(null);

	async function refresh() {
		try {
			const resp = await api.managedServerDrift();
			drift = resp.drift ?? [];
		} catch (e) {
			notifyActionFailure(m.servers_drift_list_failed(), e);
		}
	}

	onMount(refresh);

	const RESTORED: RestoreOutcome['action'][] = ['created', 'merged', 'renamed'];

	function resultTitle(outcomes: RestoreOutcome[]): string {
		const restored = outcomes.filter((r) => RESTORED.includes(r.action)).length;
		if (restored === outcomes.length) return m.servers_drift_done();
		return restored === 0
			? m.servers_drift_none()
			: m.servers_drift_partial({ restored, total: outcomes.length });
	}

	function outcomeText(r: RestoreOutcome): string {
		switch (r.action) {
			case 'created':
				return m.servers_drift_created({ name: r.name });
			case 'merged':
				return m.servers_drift_merged({ name: r.name });
			case 'renamed':
				return m.servers_drift_renamed({ name: r.name, newName: r.newName ?? r.name });
			case 'conflict':
			case 'failed':
				return m.servers_drift_failed({ name: r.name });
			default:
				return m.servers_drift_unknown({ name: (r as RestoreOutcome).name });
		}
	}

	async function restore() {
		restoring = true;
		try {
			const resp = await api.managedServerRestoreDrift({ allowRenumber: false });
			lastResult = resp.outcomes;
			await refresh();
		} catch (e) {
			notifyActionFailure(m.servers_backup_restore_failed(), e);
		} finally {
			restoring = false;
		}
	}
</script>

{#if drift.length > 0}
	<div class="drift-banner">
		<div class="drift-text">
			<strong>{m.servers_drift_detected({ count: drift.length })}</strong>
			<div class="drift-list">{drift.map((d) => d.interfaceName).join(', ')}</div>
		</div>
		<Button variant="outline-primary" size="sm" onclick={restore} loading={restoring}>
			{m.settings_backup_restore()}
		</Button>
	</div>
{/if}

{#if lastResult}
	<div class="drift-result">
		{resultTitle(lastResult)}
		{#each lastResult as r}
			<span class="drift-pill drift-{r.action}">{outcomeText(r)}</span>
		{/each}
		{#each lastResult as r}
			{#each [...(r.conflicts ?? []), r.error, r.warning].filter(Boolean) as reason}
				<div class="drift-warning">{r.newName ?? r.name}: {reason}</div>
			{/each}
		{/each}
	</div>
{/if}

<style>
	.drift-banner {
		display: flex;
		align-items: center;
		gap: 1rem;
		padding: 0.75rem 1rem;
		background: var(--color-warning-tint);
		border: 1px solid var(--color-warning-border);
		border-radius: var(--radius);
		margin-bottom: 1rem;
	}
	.drift-text {
		flex: 1;
		min-width: 0;
	}
	.drift-list {
		font-size: 0.8125rem;
		color: var(--color-text-secondary);
		margin-top: 0.25rem;
	}
	.drift-result {
		margin: 0.5rem 0 1rem;
		display: flex;
		gap: 0.5rem;
		flex-wrap: wrap;
		font-size: 0.8125rem;
	}
	.drift-warning {
		flex-basis: 100%;
		color: var(--color-warning);
	}
	.drift-pill {
		padding: 0.125rem 0.5rem;
		border-radius: 9999px;
		background: var(--color-bg-tertiary);
	}
</style>
