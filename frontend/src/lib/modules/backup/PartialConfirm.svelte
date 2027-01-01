<!-- «В копию не вошло»: что именно и почему — до того, как файл сохранён. -->
<script lang="ts">
	import { Button, KvRow, Modal } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { moduleTitle, modules } from '$lib/stores/modules';
	import { backupReason } from './backupReason';
	import type { LeftOut } from './backupState.svelte';

	let { left, onsave, onclose }: { left: LeftOut[]; onsave: () => void; onclose: () => void } = $props();
</script>

<Modal open title={m.m_backup_partial_title()} width="448px" {onclose}>
	<div class="rows">
		{#each left as item (item.name)}
			{@const view = backupReason(item.reason)}
			<KvRow label={item.title?.[locale.current] ?? moduleTitle($modules.data, item.name, locale.current)}>
				<span>{item.filesOnly ? m.m_backup_partial_files({ reason: view.text }) : view.text}</span>
				{#if view.raw}<span class="kv-muted">{view.raw}</span>{/if}
			</KvRow>
		{/each}
	</div>
	{#snippet actions()}
		<Button variant="primary" size="md" onclick={onsave}>{m.common_save()}</Button>
		<Button variant="secondary" size="md" onclick={onclose}>{m.common_cancel_action()}</Button>
	{/snippet}
</Modal>

<style>
	/* Причина в две строки: без промежутка соседние строки слипаются. */
	.rows {
		display: grid;
		gap: 10px;
	}
</style>
