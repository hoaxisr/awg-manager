<!-- «Сохранить копию»: выгрузка архива на компьютер. -->
<script lang="ts">
	import { SaveError } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { locale, m } from '$lib/i18n';
	import { modules } from '$lib/stores/modules';
	import type { BackupState } from './backupState.svelte';

	let { state: backup, busy }: { state: BackupState; busy: boolean } = $props();

	const stops = $derived(
		($modules.data ?? [])
			.filter((r) => r.backupStops && ['starting', 'running', 'waiting'].includes(r.state))
			.map((r) => r.title[locale.current])
			.join(', '),
	);
</script>

<h2 class="kv-title">{m.m_backup_save_title()}</h2>
<p class="kv-desc">{m.m_backup_save_desc()}{stops ? ` ${m.m_backup_save_stops({ names: stops })}` : ''}</p>
<Plate tone="warn">
	<b>{m.m_backup_keys_title()}</b>
	<div>{m.m_backup_keys_text()}</div>
</Plate>
<div class="kv-actions">
	<Button variant="primary" size="md" loading={backup.saving.busy} disabled={busy} onclick={() => void backup.export()}>{m.m_backup_save_button()}</Button>
</div>
<SaveError title={m.m_backup_save_failed()} error={backup.saving.error} />
