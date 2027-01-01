<!-- Две карточки, окна и итог. Пока ядро занято любой операцией, оба действия погашены. -->
<script lang="ts">
	import { LoadError } from '$lib/components/layout';
	import { Card } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { catalog } from '$lib/stores/moduleCatalog';
	import type { BackupState } from './backupState.svelte';
	import LastRestore from './LastRestore.svelte';
	import PartialConfirm from './PartialConfirm.svelte';
	import RestoreCard from './RestoreCard.svelte';
	import RestoreConfirm from './RestoreConfirm.svelte';
	import SaveCard from './SaveCard.svelte';

	// `state` в разметке занял бы имя руны.
	let { state: backup }: { state: BackupState } = $props();

	const busy = $derived(Boolean($catalog.data?.operation || backup.view.data?.operation));
</script>

<div class="cards">
	<Card padding="none"><div class="inner"><SaveCard state={backup} {busy} /></div></Card>
	<Card padding="none"><div class="inner"><RestoreCard state={backup} {busy} /></div></Card>
</div>

{#if backup.view.error}
	<div class="refused"><LoadError title={m.m_backup_load_failed()} error={backup.view.error} onretry={() => backup.view.reload()} /></div>
{/if}
{#if backup.view.data}
	<LastRestore view={backup.view.data} />
{/if}

{#if backup.pick}
	<RestoreConfirm
		preview={backup.pick.preview}
		changed={backup.changed}
		busy={backup.restoring.busy}
		error={backup.restoring.error}
		onconfirm={() => void backup.restore()}
		onclose={() => backup.cancel()}
	/>
{/if}
{#if backup.partial}
	<PartialConfirm left={backup.partial.left} onsave={() => backup.savePartial()} onclose={() => (backup.partial = null)} />
{/if}

<style>
	.cards {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(340px, 100%), 1fr));
		gap: 12px;
	}

	.inner {
		padding: 16px;
	}

	.refused {
		margin-top: 16px;
	}
</style>
