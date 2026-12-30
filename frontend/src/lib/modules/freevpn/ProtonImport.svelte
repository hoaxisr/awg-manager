<!-- Свои файлы `.conf` ProtonVPN: выбрать несколько или вставить текст. Внутри ключи: живут, пока окно открыто. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, FileLink, Input } from '$lib/components/ui';
	import { readConfFile, type ConfFile } from '$lib/utils/confFile';
	import DraftDrawer from './DraftDrawer.svelte';
	import { apiErrorMessage } from './errors';
	import { splitConfs } from './proton';
	import StateNotice from './StateNotice.svelte';

	interface Props {
		saving: boolean;
		error: unknown;
		/** Аккаунт уже есть: файлы его заменят. */
		replaces: boolean;
		onsave: (confs: string[]) => void;
		onclose: () => void;
	}

	let { saving, error, replaces, onsave, onclose }: Props = $props();

	/** Больше модуль за раз не примет. */
	const MAX = 64;

	let files = $state.raw<ConfFile[]>([]);
	let text = $state('');

	const confs = $derived([...files.flatMap((f) => splitConfs(f.content)), ...splitConfs(text)]);

	async function add(file: File): Promise<void> {
		const conf = await readConfFile(file);
		if (conf) files = [...files, conf];
	}

	/** Общий текст отказа не говорит, какие файлы нужны. */
	const problem = $derived(
		error instanceof ApiError && error.code === 'freevpn.invalid_input' ? m.m_freevpn_proton_import_bad() : apiErrorMessage(error),
	);
</script>

<DraftDrawer
	open
	title={m.m_freevpn_proton_import_title()}
	dirty={confs.length > 0}
	{saving}
	saveLabel={m.m_freevpn_proton_import_save()}
	saveDisabled={confs.length === 0 || confs.length > MAX}
	onsave={() => onsave(confs)}
	{onclose}
>
	<p>{m.m_freevpn_proton_import_desc()}</p>
	{#if replaces}<p>{m.m_freevpn_proton_import_replaces()}</p>{/if}
	<div class="files">
		<FileLink label={m.m_freevpn_proton_import_pick()} accept=".conf" multiple variant="secondary" size="md" disabled={saving} onpick={add} />
		{#if files.length > 0}
			<span>{files.map((f) => f.name).join(', ')}</span>
			<Button variant="link" disabled={saving} onclick={() => (files = [])}>{m.m_freevpn_proton_import_clear()}</Button>
		{/if}
	</div>
	<Input
		label={m.m_freevpn_proton_import_paste()}
		bind:value={text}
		rows={8}
		spellcheck={false}
		placeholder="[Interface]"
		disabled={saving}
		error={confs.length > MAX ? m.m_freevpn_proton_import_max({ max: MAX }) : undefined}
		fullWidth
	/>
	{#if error}<StateNotice tone="error" alert>{problem}</StateNotice>{/if}
</DraftDrawer>

<style>
	.files {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 14px;
		overflow-wrap: anywhere;
	}
</style>
