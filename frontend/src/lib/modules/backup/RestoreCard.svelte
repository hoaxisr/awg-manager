<!-- «Восстановить»: выбор файла копии. Отказ проверки файла — под областью. -->
<script lang="ts">
	import { DropZone, FileLink } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { failure } from '$lib/utils/failure';
	import type { BackupState } from './backupState.svelte';

	let { state: backup, busy }: { state: BackupState; busy: boolean } = $props();

	const off = $derived(busy || backup.checking.busy);
	const refused = $derived(backup.checking.error ? failure(backup.checking.error) : null);
	const choose = (file: File) => void backup.choose(file);
</script>

<h2 class="kv-title">{m.m_backup_restore_title()}</h2>
<p class="kv-desc">{m.m_backup_restore_desc()}</p>
<div class="pick">
	<DropZone label={m.m_backup_restore_title()} enabled={!off} guard title={m.m_backup_drop_title()} ondropfile={choose}>
		<div class="area">
			<span>{m.m_backup_drop_text()}</span>
			<FileLink label={m.m_backup_drop_pick()} accept=".json,application/json" disabled={off} testId="backup-file" onpick={choose} />
		</div>
	</DropZone>
</div>
{#if refused}
	<Plate tone="error" role="alert">
		{m.m_backup_check_failed()}: {refused.reason}
		{#if refused.details}<details><summary>{m.failure_details()}</summary>{refused.details}</details>{/if}
	</Plate>
{/if}

<style>
	.pick {
		margin-top: 16px;
	}

	.area {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 2px;
		min-height: 116px;
		padding: 16px;
		text-align: center;
		font-size: 14px;
		color: var(--color-text-secondary);
		border: 2px dashed var(--color-border);
		border-radius: var(--radius-sm);
	}
</style>
