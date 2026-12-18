<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import WarpAccountAltDrawer from '../drawers/WarpAccountAltDrawer.svelte';
	import WarpAddressDrawer from '../drawers/WarpAddressDrawer.svelte';
	import WarpLicenseDrawer from '../drawers/WarpLicenseDrawer.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import { formatTime, shortId, warpErrorMessage } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	let drawer = $state<'address' | 'license' | 'alt' | null>(null);
	let confirm = $state<'reissue' | 'delete' | null>(null);
	let busy = $state(false);

	const ws = $derived(st.ws);
	const account = $derived(ws?.account ?? null);
	const inUseBy = $derived((ws?.accountKeyInUseBy ?? '').trim());
	const checkError = $derived((ws?.accountKeyCheckError ?? '').trim());
	// Аккаунта не стало (удалён, в том числе из другой вкладки): окно без него не нужно.
	$effect(() => {
		if (!account && (drawer === 'address' || drawer === 'license')) drawer = null;
	});
	const keyLocked = $derived(!!inUseBy || !!checkError);

	async function run(action: () => Promise<unknown>, okMessage: string): Promise<void> {
		busy = true;
		try {
			await action();
			notifications.success(okMessage);
			confirm = null;
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busy = false;
		}
	}

	const register = () => run(() => api.warpscoutRegister(), m.warpscout_acct_registered());
	const remove = () => run(() => api.warpscoutDeleteAccount(), m.warpscout_acct_deleted());
</script>

<section class="acct-section">
	<h2 class="acct-title">{m.freevpn_acct_title()}</h2>
	<p class="acct-desc">{m.freevpn_acct_desc()}</p>

	{#if account}
		<div class="acct-row">
			<span class="acct-label">{m.freevpn_acct_row_account()}</span>
			<span class="acct-value">
				<Badge
					state={account.licenseUnverified && !account.warpPlus ? 'warn' : 'ok'}
					uppercase
				>
					{account.warpPlus
						? 'WARP+'
						: account.licenseUnverified
							? m.warpscout_acct_unverified_pill()
							: !account.accountType || account.accountType === 'free'
								? 'WARP Free'
								: account.accountType}
				</Badge>
				{#if account.imported}
					<Badge state="off" uppercase>{m.warpscout_acct_imported_pill()}</Badge>
				{/if}
			</span>
		</div>
		<div class="acct-row">
			<span class="acct-label">{m.freevpn_acct_row_address()}</span>
			<span class="acct-value acct-mono">{account.addressV4 || '—'}</span>
		</div>
		<div class="acct-row">
			<span class="acct-label">{m.freevpn_acct_row_device()}</span>
			<span class="acct-value">
				<span class="acct-mono" title={account.id}>{shortId(account.id)}</span>
				<span class="acct-muted">· {m.warpscout_acct_created()} {formatTime(account.createdAt)}</span>
			</span>
		</div>
		<div class="acct-row">
			<span class="acct-label">{m.warpscout_acct_keys()}</span>
			<span class="acct-value">{m.warpscout_acct_encrypted()}</span>
		</div>

		{#if account.licenseUnverified && !account.warpPlus}
			<p class="field-callout-warn">{m.warpscout_license_unverified_hint()}</p>
		{/if}
		{#if inUseBy}
			<p class="field-callout-warn">{m.warpscout_acct_key_in_use_warn({ name: inUseBy })}</p>
		{:else if checkError}
			<p class="field-callout-warn">{m.warpscout_acct_key_check_err({ err: checkError })}</p>
		{/if}

		<div class="acct-links">
			<button type="button" class="acct-link" disabled={busy} onclick={() => (drawer = 'address')}>
				{m.freevpn_acct_change_address()}
			</button>
			<button type="button" class="acct-link" disabled={busy} onclick={() => (drawer = 'license')}>
				{m.freevpn_acct_license_link()}
			</button>
			<button type="button" class="acct-link" disabled={busy} onclick={() => (drawer = 'alt')}>
				{m.freevpn_acct_alt_link()}
			</button>
			<button
				type="button"
				class="acct-link"
				disabled={busy || keyLocked}
				onclick={() => (confirm = 'reissue')}
			>
				{m.warpscout_reissue_btn()}
			</button>
			<button
				type="button"
				class="acct-link acct-link-danger"
				disabled={busy || keyLocked}
				onclick={() => (confirm = 'delete')}
			>
				{m.common_delete()}
			</button>
		</div>
	{:else}
		<div class="acct-row">
			<span class="acct-label">{m.freevpn_acct_row_account()}</span>
			<span class="acct-value"><Badge state="off" uppercase>{m.freevpn_acct_none()}</Badge></span>
		</div>
		<div class="acct-links">
			<Button variant="primary" loading={busy} onclick={register}>{m.warpscout_register_btn()}</Button>
			<button type="button" class="acct-link" disabled={busy} onclick={() => (drawer = 'alt')}>
				{m.freevpn_acct_alt_link()}
			</button>
		</div>
	{/if}
</section>

{#if drawer === 'address' && account}
	<WarpAddressDrawer
		{account}
		targets={st.targets}
		usedIpv4={ws?.usedIpv4 ?? []}
		onclose={() => (drawer = null)}
		onchanged={() => st.reload()}
	/>
{:else if drawer === 'license' && account}
	<WarpLicenseDrawer {account} onclose={() => (drawer = null)} onchanged={() => st.reload()} />
{:else if drawer === 'alt'}
	<WarpAccountAltDrawer
		hasExistingAccount={!!account}
		accountKeyInUseBy={inUseBy}
		accountKeyCheckError={checkError}
		onclose={() => (drawer = null)}
		onchanged={() => st.reload()}
	/>
{/if}

<ConfirmModal
	open={confirm === 'reissue'}
	title={m.warpscout_confirm_reissue_title()}
	message={m.warpscout_confirm_reissue_msg()}
	secondary={m.warpscout_confirm_reissue_sec()}
	confirmLabel={m.warpscout_reissue_btn()}
	variant="danger"
	{busy}
	onConfirm={register}
	onClose={() => (confirm = null)}
/>

<ConfirmModal
	open={confirm === 'delete'}
	title={m.warpscout_confirm_del_acct_title()}
	message={m.warpscout_confirm_del_acct_msg()}
	secondary={m.warpscout_confirm_del_acct_sec()}
	confirmLabel={m.common_delete()}
	variant="danger"
	{busy}
	onConfirm={remove}
	onClose={() => (confirm = null)}
/>

<style>
	.acct-section {
		margin-bottom: 24px;
	}
	.acct-title {
		margin: 0;
		font-size: 16px;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.acct-desc {
		margin: 2px 0 8px;
		font-size: 13px;
		color: var(--color-text-muted);
	}
	.acct-row {
		display: grid;
		grid-template-columns: minmax(7rem, 200px) 1fr;
		align-items: center;
		gap: 12px;
		min-height: 34px;
		font-size: 14px;
	}
	.acct-label {
		color: var(--color-text-muted);
	}
	.acct-value {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 6px;
		min-width: 0;
		color: var(--color-text-primary);
	}
	.acct-mono {
		font-family: var(--font-mono);
		font-size: 13px;
	}
	.acct-muted {
		font-size: 12px;
		color: var(--color-text-muted);
	}
	.acct-links {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px 18px;
		margin-top: 10px;
	}
	.acct-link {
		padding: 0;
		border: 0;
		background: none;
		font: inherit;
		font-size: 14px;
		color: var(--color-accent);
		cursor: pointer;
	}
	.acct-link:hover:not(:disabled) {
		text-decoration: underline;
	}
	.acct-link:disabled {
		color: var(--color-text-muted);
		cursor: not-allowed;
	}
	.acct-link-danger:not(:disabled) {
		color: var(--color-error);
	}
</style>
