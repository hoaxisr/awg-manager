<!-- Файлы, которые называют свои способы (`blob`). Поставляемые с firc в списке не значатся. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, ConfirmModal, Input, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatBytes } from '$lib/utils/format';
	import type { DesyncStore } from './desync.svelte';
	import { errorView } from './errors';
	import FileButton from './FileButton.svelte';
	import { isFileName } from './strategyInput';

	interface Props {
		store: DesyncStore;
		readonly: boolean;
		onclose: () => void;
	}

	let { store, readonly, onclose }: Props = $props();

	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	let removing = $state<string | null>(null);
	/** Выбранный, но ещё не отправленный: имя можно поправить. */
	let picked = $state.raw<{ name: string; data: string } | null>(null);
	const taken = $derived(store.files?.some((f) => f.name === picked?.name) === true);

	async function upload() {
		// После отказа форма остаётся: имя правят и отправляют снова.
		if (await store.uploadFile(picked!.name, picked!.data)) picked = null;
	}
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
		{#if store.files}<p class="kv-muted">{m.m_firc_files_empty()}</p>{/if}
	{/each}
	{#if store.filesError}<Notice tone="warn">{m.m_firc_ways_failed()}</Notice>{/if}
	{#if !readonly}
		{#if picked}
			<div class="picked">
				<Input
					label={m.m_firc_file_name()}
					value={picked.name}
					oninput={(name) => (picked = { ...picked!, name })}
					error={isFileName(picked.name) ? undefined : m.m_firc_file_name_bad()}
					spellcheck={false}
					fullWidth
				/>
				{#if taken}<p class="kv-muted" role="status">{m.m_firc_file_replaces()}</p>{/if}
				<div class="kv-actions">
					<Button size="md" variant="primary" disabled={!isFileName(picked.name) || store.pending.size > 0} onclick={() => void upload()}>
						{taken ? m.m_firc_file_replace() : m.m_firc_file_upload()}
					</Button>
					<Button size="md" onclick={() => (picked = null)}>{m.common_cancel()}</Button>
				</div>
			</div>
		{:else}
			<div class="kv-actions">
				<FileButton label={m.m_firc_file_upload()} onfile={(name, data) => (picked = { name, data })} />
			</div>
		{/if}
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

<style>
	.picked {
		margin-top: 18px;
	}
</style>
