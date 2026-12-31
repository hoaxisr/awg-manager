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

	/** `from` — имя файла; у вставленного текста его нет. */
	const parts = $derived([
		...files.flatMap((f) => splitConfs(f.content).map((conf) => ({ conf, from: f.name }))),
		...splitConfs(text).map((conf) => ({ conf, from: '' })),
	]);
	/** Откуда взято отправленное: после отказа список могли поправить. */
	let sent: string[] = [];

	async function add(file: File): Promise<void> {
		const conf = await readConfFile(file);
		if (conf) files = [...files, conf];
	}

	/** Общий текст отказа не говорит, какие файлы нужны. Номер негодного модуль считает с единицы. */
	const problem = $derived.by(() => {
		if (!(error instanceof ApiError) || error.code !== 'freevpn.invalid_input') return apiErrorMessage(error);
		const from = sent[Number(error.details?.conf) - 1];
		if (from === undefined) return m.m_freevpn_proton_import_bad();
		return from ? m.m_freevpn_proton_import_bad_file({ name: from }) : m.m_freevpn_proton_import_bad_text();
	});

	function save(): void {
		sent = parts.map((p) => p.from);
		onsave(parts.map((p) => p.conf));
	}
</script>

<DraftDrawer
	open
	title={m.m_freevpn_proton_import_title()}
	dirty={parts.length > 0}
	{saving}
	saveLabel={m.m_freevpn_proton_import_save()}
	saveDisabled={parts.length === 0 || parts.length > MAX}
	onsave={save}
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
		error={parts.length > MAX ? m.m_freevpn_proton_import_max({ max: MAX }) : undefined}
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
