<!-- Файлы, которые называют свои способы (`blob`). Поставляемые с firc в списке не значатся. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, ConfirmModal, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatBytes } from '$lib/utils/format';
	import type { DesyncStore } from './desync.svelte';
	import { errorView } from './errors';
	import FileButton from './FileButton.svelte';

	interface Props {
		store: DesyncStore;
		readonly: boolean;
		onclose: () => void;
	}

	let { store, readonly, onclose }: Props = $props();

	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	let removing = $state<string | null>(null);
</script>

<SideDrawer open title={m.m_firc_ways_files()} onClose={onclose}>
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
	{#each store.files ?? [] as file (file.name)}
		<CardRow title={file.name} note={[formatBytes(file.size), file.usedBy?.length ? m.m_firc_file_used({ names: file.usedBy.join(', ') }) : ''].filter(Boolean).join(' · ')}>
			{#if !readonly}
				<Button variant="link-danger" ariaLabel={m.m_firc_own_delete_named({ name: file.name })} disabled={store.pending.size > 0} onclick={() => (removing = file.name)}>
					{m.common_delete()}
				</Button>
			{/if}
		</CardRow>
	{:else}
		<p class="kv-muted">{m.m_firc_files_empty()}</p>
	{/each}
	{#if !readonly}
		<div class="kv-actions">
			<FileButton label={m.m_firc_file_upload()} disabled={store.pending.size > 0} onfile={(name, data) => void store.uploadFile(name, data)} />
		</div>
	{/if}
</SideDrawer>

<ConfirmModal
	open={removing !== null}
	title={m.m_firc_file_delete_title({ name: removing ?? '' })}
	message={m.m_firc_own_delete_text()}
	onConfirm={() => {
		const name = removing!;
		removing = null;
		void store.deleteFile(name);
	}}
	onClose={() => (removing = null)}
/>
