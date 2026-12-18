<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Input } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpAccount } from '$lib/types/warpscout';
	import { warpErrorMessage } from '../warpscoutUi';
	import WarpDrawerShell from './WarpDrawerShell.svelte';

	interface Props {
		account: WarpAccount;
		onclose: () => void;
		onchanged: () => void | Promise<void>;
	}

	let { account, onclose, onchanged }: Props = $props();

	let key = $state('');
	let busy = $state(false);

	const hasToken = $derived(account.hasToken !== false);
	const dirty = $derived(key.trim() !== '');

	async function bind(e?: SubmitEvent): Promise<void> {
		e?.preventDefault();
		const k = key.trim();
		if (!hasToken || !k) return;
		busy = true;
		try {
			const acct = await api.warpscoutLicense(k);
			if (acct.warpPlus) {
				notifications.success(m.warpscout_license_plus_applied());
			} else if (acct.licenseUnverified) {
				notifications.warning(m.warpscout_license_unverified());
			} else {
				notifications.warning(m.warpscout_license_free_tier());
			}
			onclose();
			await onchanged();
		} catch (err) {
			notifications.error(warpErrorMessage(err));
		} finally {
			busy = false;
		}
	}
</script>

<WarpDrawerShell
	title={m.freevpn_acct_license_link()}
	description={m.freevpn_drawer_desc_license()}
	{dirty}
	locked={busy}
	{onclose}
>
	{#if hasToken}
		<form class="drawer-form" onsubmit={bind}>
			<label class="field-label" for="warp-license">{m.warpscout_license_label()}</label>
			<Input
				id="warp-license"
				type="password"
				placeholder="xxxxxxxx-xxxxxxxx-xxxxxxxx"
				autocomplete="off"
				fullWidth
				bind:value={key}
			/>
		</form>
	{:else}
		<p class="field-hint">{m.warpscout_acct_notoken_hint()}</p>
	{/if}
	{#snippet actions(cancel)}
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
		{#if hasToken}
			<Button variant="primary" loading={busy} disabled={!dirty} onclick={() => bind()}>
				{m.warpscout_license_bind()}
			</Button>
		{/if}
	{/snippet}
</WarpDrawerShell>

<style>
	.drawer-form {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
	}
</style>
