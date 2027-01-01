<!-- «Загрузить аккаунт»: файл wgcf, .conf или .json. Внутри ключи: живёт, пока окно открыто. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import FilePicker from '$lib/components/ui/FilePicker.svelte';
	import { readConfFile, type ConfFile } from '$lib/utils/confFile';
	import { importAccount } from './accountApi';
	import DraftDrawer from './DraftDrawer.svelte';
	import { apiErrorMessage } from './errors';
	import StateNotice from './StateNotice.svelte';
	import type { FreeVpnState } from './state.svelte';

	interface Props {
		st: FreeVpnState;
		onclose: () => void;
	}

	let { st, onclose }: Props = $props();

	let file = $state.raw<ConfFile | null>(null);
	let saving = $state(false);
	let error = $state.raw<unknown>(null);

	async function pick(next: File): Promise<void> {
		const read = await readConfFile(next);
		if (!read) return;
		file = read;
		error = null;
	}

	async function save(): Promise<void> {
		saving = true;
		error = null;
		try {
			await importAccount(file!.content);
			onclose();
			void st.reload();
		} catch (e) {
			error = e;
		} finally {
			saving = false;
		}
	}
</script>

<DraftDrawer open title={m.m_freevpn_import_title()} dirty={file !== null} {saving} saveLabel={m.m_freevpn_proton_import_save()} saveDisabled={!file} onsave={save} {onclose}>
	{#if st.data?.account}<p>{m.m_freevpn_import_replaces()}</p>{/if}
	<div class="area">
		<p>{m.m_freevpn_import_desc()}</p>
		<FilePicker
			label={m.m_freevpn_import_pick()}
			accept=".toml,.conf,.json"
			names={file ? [file.name] : []}
			disabled={saving}
			dropTitle={m.m_freevpn_import_drop()}
			clearLabel={m.m_freevpn_proton_import_clear()}
			onpick={pick}
			onclear={() => (file = null)}
		/>
	</div>
	<p class="kv-muted">{m.m_freevpn_import_no_token()}</p>
	{#if error}
		<StateNotice tone="error" alert>
			{error instanceof ApiError && error.code === 'freevpn.invalid_input' ? m.m_freevpn_import_bad() : apiErrorMessage(error)}
		</StateNotice>
	{/if}
</DraftDrawer>

<style>
	.area {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 10px;
		padding: 18px 12px;
		border: 1px dashed var(--color-border);
		border-radius: var(--radius);
		text-align: center;
	}
	.area p {
		margin: 0;
		color: var(--color-text-muted);
	}
</style>
