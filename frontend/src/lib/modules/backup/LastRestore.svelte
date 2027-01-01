<!-- Ход идущего восстановления или итог последнего: по строке на часть копии. -->
<script lang="ts">
	import type { BackupPart, BackupView } from './api';
	import { Badge, KvRow } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { moduleTitle, modules } from '$lib/stores/modules';
	import { formatDay, formatDayTime } from '$lib/utils/format';
	import { backupReason } from './backupReason';

	let { view }: { view: BackupView } = $props();

	const BADGE = {
		pending: ['off', m.m_backup_state_pending],
		running: ['off', m.m_backup_state_running],
		restored: ['ok', m.m_backup_state_restored],
		skipped: ['warn', m.m_backup_state_skipped],
		failed: ['err', m.m_backup_state_failed],
		unknown: ['warn', m.m_backup_state_unknown],
	} as const;

	const running = $derived(view.operation?.kind === 'restore' ? view.operation : null);
	const parts = $derived((running ?? view.last)?.parts);

	const title = (p: BackupPart) =>
		p.id === 'core' ? m.m_backup_part_core() : (p.title?.[locale.current] ?? moduleTitle($modules.data, p.id, locale.current));
</script>

{#if parts}
	<section class="kv-section last">
		<h2 class="kv-title">{running ? m.m_backup_running_title() : m.m_backup_last_title()}</h2>
		{#if running}
			<p class="kv-desc">{m.m_backup_running_desc()}</p>
		{:else if view.last}
			<p class="kv-desc">{m.m_backup_last_dates({ when: formatDayTime(view.last.finishedAt), from: formatDay(view.last.exportedAt) })}</p>
		{/if}
		{#each parts as part (part.id)}
			{@const [tone, label] = BADGE[part.state]}
			{@const why = part.reason && backupReason(part.reason)}
			<KvRow label={title(part)}>
				<Badge state={tone}>{label()}</Badge>
				{#if why}
					<span>{why.text}</span>
					{#if why.raw}<span class="kv-muted">{why.raw}</span>{/if}
				{/if}
			</KvRow>
		{/each}
	</section>
{/if}

<style>
	.last {
		margin-top: 26px;
	}

	/* Причина в несколько строк на телефоне: без отступа соседние строки слипаются. */
	.last :global(.kv-row) {
		padding-block: 4px;
	}
</style>
