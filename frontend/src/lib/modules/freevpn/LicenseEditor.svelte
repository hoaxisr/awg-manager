<!-- «Ключ WARP+»: основного аккаунта или того, что у подключения свой. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Input } from '$lib/components/ui';
	import { setLicense } from './accountApi';
	import DraftDrawer from './DraftDrawer.svelte';
	import { apiErrorMessage } from './errors';
	import StateNotice from './StateNotice.svelte';
	import type { FreeVpnState } from './state.svelte';

	interface Props {
		st: FreeVpnState;
		/** Только у подключения со своим аккаунтом. */
		tunnelId?: string;
		onclose: () => void;
	}

	let { st, tunnelId, onclose }: Props = $props();

	// Секрет: живёт, пока окно открыто.
	let key = $state('');
	let saving = $state(false);
	let error = $state.raw<unknown>(null);

	async function save(): Promise<void> {
		saving = true;
		error = null;
		try {
			await setLicense(key.trim(), tunnelId);
			onclose();
			void st.reload();
		} catch (e) {
			error = e;
		} finally {
			saving = false;
		}
	}
</script>

<DraftDrawer open title={m.m_freevpn_license_title()} dirty={key !== ''} {saving} saveDisabled={key.trim() === ''} onsave={save} {onclose}>
	<p>{m.m_freevpn_license_desc()}</p>
	<Input label={m.m_freevpn_license_key()} hint={m.m_freevpn_license_hint()} bind:value={key} disabled={saving} spellcheck={false} autocomplete="off" fullWidth />
	{#if error}<StateNotice tone="error" alert>{apiErrorMessage(error)}</StateNotice>{/if}
</DraftDrawer>
