<!-- «Восстановить из копии?»: что в файле и что восстановление удалит и перезапустит. -->
<script lang="ts">
	import { SaveError } from '$lib/components/layout';
	import { Button, KvRow, Modal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import type { BackupPreview } from './api';
	import { locale, m } from '$lib/i18n';
	import { formatDayTime } from '$lib/utils/format';
	import { backupReason } from './backupReason';

	interface Props {
		preview: BackupPreview;
		/** Список удаляемых изменился: окно показано заново. */
		changed: boolean;
		busy: boolean;
		error: unknown;
		onconfirm: () => void;
		onclose: () => void;
	}

	let { preview, changed, busy, error, onconfirm, onclose }: Props = $props();

	const lang = $derived(locale.current);
	const restored = $derived(preview.modules.filter((x) => x.verdict === 'restore'));
	const skipped = $derived(preview.modules.filter((x) => x.verdict === 'skip'));
</script>

<Modal open title={m.m_backup_confirm_title()} width="448px" onclose={onclose}>
	{#if changed}
		<Plate tone="error" role="alert">{m.m_backup_confirm_changed()}</Plate>
	{/if}
	<KvRow label={m.m_backup_confirm_date()} value={formatDayTime(preview.exportedAt, true)} />
	<KvRow label={m.m_backup_confirm_tunnels()} value={String(preview.tunnels)} />
	{#if restored.length}
		<KvRow label={m.m_backup_confirm_modules()} value={restored.map((x) => x.title[lang]).join(', ')} />
	{/if}
	{#if skipped.length}
		<KvRow label={m.m_backup_confirm_skipped()}>
			{#each skipped as x (x.name)}
				<div>{x.title[lang]}{#if x.reason}: {backupReason(x.reason).text}{/if}</div>
			{/each}
		</KvRow>
	{/if}
	{#if preview.deletes.length || preview.restarts.length}
		<Plate tone="warn">
			{#if preview.deletes.length}
				<b>{m.m_backup_confirm_deletes({ count: preview.deletes.length })}</b>
				<div>
					{preview.deletes.map((t) => t.name).join(', ')}.
					{#if preview.restarts.length}{m.m_backup_confirm_restarts_rest()}{/if}
				</div>
			{:else}
				{m.m_backup_confirm_restarts()}
			{/if}
		</Plate>
	{/if}
	<SaveError title={m.failure_not_done()} {error} />
	{#snippet actions()}
		<Button variant="danger" size="md" loading={busy} onclick={onconfirm}>{m.m_backup_confirm_restore()}</Button>
		<Button variant="secondary" size="md" disabled={busy} onclick={onclose}>{m.common_cancel_action()}</Button>
	{/snippet}
</Modal>
