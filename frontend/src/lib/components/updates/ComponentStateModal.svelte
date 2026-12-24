<!-- Почему компонент не работает и что с ним можно сделать. Действия присылает ядро. -->
<script lang="ts">
	import type { KeepSettings, ModuleRow } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Button, ConfirmModal, Modal } from '$lib/components/ui';
	import { actionLabel, isBroken, isUnreadable, type TableRow } from './view';

	interface Props {
		row: ModuleRow;
		/** Та же строка таблицы: название и состояние на языке панели. */
		shown: TableRow;
		busy: boolean;
		/** Идёт операция: ставить и удалять ядро откажется — операция у него одна на всех. Остальное — по `row.actions`. */
		operating: boolean;
		/** Отказ последнего действия. */
		error: unknown;
		/** Совет к отказу. */
		note?: string;
		onaction: (action: string, settings: KeepSettings) => void;
		onclose: () => void;
	}

	let { row, shown, busy, operating, error, note, onaction, onclose }: Props = $props();

	/** Необратимое действие ждёт подтверждения. */
	let asking = $state<'reset' | 'uninstall' | null>(null);
	let withSettings = $state(false);

	const actions = $derived(
		row.actions.flatMap((id) => {
			const label = actionLabel(id, row);
			return label === null ? [] : [{ id, label }];
		}),
	);

	function act(id: string): void {
		if (id === 'reset' || id === 'uninstall') {
			withSettings = false;
			asking = id;
		} else onaction(id, 'keep');
	}

	function confirmed(): void {
		if (asking === null) return;
		onaction(asking, withSettings ? 'delete' : 'keep');
		asking = null;
	}
</script>

<Modal open title={shown.title} size="lg" {onclose}>
	<p class="status">{shown.status}</p>
	{#if row.reason && isBroken(row)}
		<!-- Ядро начинает причину теми же словами. -->
		<details class="reason"><summary>{m.failure_details()}</summary>{row.reason}</details>
	{:else if row.reason && row.reason !== shown.status}
		<p class="reason">{row.reason}</p>
	{/if}
	{#if row.stderrTail?.length}
		<p class="kv-muted">{m.components_output_tail()}</p>
		<pre class="tail">{row.stderrTail.join('\n')}</pre>
	{/if}
	<div class="error"><SaveError title={m.failure_not_done()} {error} {note} /></div>
	{#if actions.length}
		<div class="kv-actions">
			{#each actions as { id, label } (id)}
				<Button variant={id === 'uninstall' ? 'outline-danger' : 'secondary'} size="md" disabled={busy || (operating && (id === 'install' || id === 'uninstall'))} onclick={() => act(id)}>{label}</Button>
			{/each}
		</div>
	{/if}
</Modal>

<ConfirmModal
	open={asking === 'reset'}
	title={m.components_reset_title({ name: shown.title })}
	message={m.components_reset_message()}
	confirmLabel={m.components_action_reset()}
	onConfirm={confirmed}
	onClose={() => (asking = null)}
/>
<ConfirmModal
	open={asking === 'uninstall'}
	title={m.components_uninstall_title({ name: shown.title })}
	message={isBroken(row) ? m.components_uninstall_broken() : isUnreadable(row) ? m.components_force_message() : ''}
	onConfirm={confirmed}
	onClose={() => (asking = null)}
>
	<label class="with-settings">
		<input type="checkbox" bind:checked={withSettings} />
		<span>{m.components_with_settings()}</span>
	</label>
	<p class="kept">{withSettings ? m.components_own_settings_deleted() : m.components_own_settings_kept()}</p>
</ConfirmModal>

<style>
	.status {
		margin: 0;
	}

	.reason {
		margin: 8px 0 0;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}

	.reason summary {
		cursor: pointer;
	}

	.kv-muted {
		margin: 16px 0 4px;
	}

	.tail {
		margin: 0;
		padding: 10px 12px;
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		font-family: var(--font-mono);
		font-size: 12px;
		line-height: 1.5;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.error:not(:empty) {
		margin-top: 12px;
	}

	/* Снизу вместе с отступом окна — как по бокам: футера у окна нет. */
	.kv-actions {
		margin-top: 16px;
		padding-bottom: 8px;
	}

	.with-settings {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 0;
	}

	.kept {
		margin: 6px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
