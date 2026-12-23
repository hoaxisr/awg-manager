<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, EditorShell, Input } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { setWarpLicense, type PublicWarpAccount } from '../api';
	import { warpErrorCause } from '../errors';

	interface Props {
		account: PublicWarpAccount;
		onclose: () => void;
		onchanged: () => void | Promise<void>;
	}

	let { account, onclose, onchanged }: Props = $props();

	let key = $state('');
	let busy = $state(false);

	// П. 7: импортированный аккаунт с токеном (`hasToken: true`) поддерживает привязку лицензии.
	const hasToken = $derived(account.hasToken);
	const canClear = $derived(account.warpPlus || account.licenseUnverified);
	const dirty = $derived(key.trim() !== '');

	async function bind(e?: SubmitEvent): Promise<void> {
		e?.preventDefault();
		const k = key.trim();
		if (!hasToken || !k) return;
		busy = true;
		try {
			const acct = await setWarpLicense(k);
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
			notifyActionFailure(m.freevpn_fail_license(), warpErrorCause(err));
		} finally {
			busy = false;
		}
	}

	async function clearLicense(): Promise<void> {
		busy = true;
		try {
			await setWarpLicense('');
			notifications.success(m.m_freevpn_license_cleared());
			onclose();
			await onchanged();
		} catch (err) {
			notifyActionFailure(m.freevpn_fail_license(), warpErrorCause(err));
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={m.freevpn_acct_license_link()}
	description={m.freevpn_drawer_desc_license()}
	{dirty}
	locked={busy}
	{onclose}
>
	{#if hasToken}
		<form class="editor-form" onsubmit={bind}>
			<Input
				label={m.warpscout_license_label()}
				id="freevpn-license"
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
		{#if hasToken}
			<Button variant="primary" loading={busy} disabled={!dirty} onclick={() => bind()}>
				{m.warpscout_license_bind()}
			</Button>
		{/if}
		{#if canClear}
			<Button variant="secondary" loading={busy} onclick={() => clearLicense()}>
				{m.m_freevpn_license_clear_btn()}
			</Button>
		{/if}
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.editor-form {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}
</style>
