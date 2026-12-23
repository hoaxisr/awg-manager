<!-- Содержимое шага «Аккаунт WARP». -->
<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import WarpAccountAltEditor from '../editors/WarpAccountAltEditor.svelte';
	import WarpAddressEditor from '../editors/WarpAddressEditor.svelte';
	import WarpLicenseEditor from '../editors/WarpLicenseEditor.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import { accountTierLabel, formatTime, shortId, warpCause } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
		/** Аккаунта не было, и он появился. */
		onready?: () => void;
	}

	let { st, onready }: Props = $props();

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

	/** После нового аккаунта: вид раздела сменился вместе с нажатой кнопкой. */
	async function reload(): Promise<void> {
		const had = !!st.ws?.account;
		await st.reload();
		if (!had && st.ws?.account) onready?.();
	}

	async function run(action: () => Promise<unknown>, okMessage: string, failMessage: string): Promise<void> {
		busy = true;
		try {
			await action();
			notifications.success(okMessage);
			confirm = null;
			await reload();
		} catch (e) {
			notifyActionFailure(failMessage, warpCause(e));
		} finally {
			busy = false;
		}
	}

	const register = () => run(() => api.warpscoutRegister(), m.warpscout_acct_registered(), m.freevpn_fail_register());
	const remove = () => run(() => api.warpscoutDeleteAccount(), m.warpscout_acct_deleted(), m.freevpn_fail_delete());
</script>

{#if account}
	<div class="kv-row">
		<span class="kv-label">{m.freevpn_acct_row_account()}</span>
		<span class="kv-value">
			<Badge state={account.licenseUnverified && !account.warpPlus ? 'warn' : 'ok'}>
				{accountTierLabel(account)}
			</Badge>
			{#if account.imported}
				<Badge state="off">{m.warpscout_acct_imported_pill()}</Badge>
			{/if}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.freevpn_acct_row_address()}</span>
		<span class="kv-value kv-mono">{account.addressV4 || '—'}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.freevpn_acct_row_device()}</span>
		<span class="kv-value">
			<span class="kv-mono" title={account.id}>{shortId(account.id)}</span>
			<span class="kv-muted">· {m.warpscout_acct_created()} {formatTime(account.createdAt)}</span>
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.warpscout_acct_keys()}</span>
		<span class="kv-value">{m.warpscout_acct_encrypted()}</span>
	</div>

	{#if account.licenseUnverified && !account.warpPlus}
		<p class="field-callout-warn">{m.warpscout_license_unverified_hint()}</p>
	{/if}
	{#if inUseBy}
		<p class="field-callout-warn">{m.warpscout_acct_key_in_use_warn({ name: inUseBy })}</p>
	{:else if checkError}
		<p class="field-callout-warn">{m.warpscout_acct_key_check_err({ err: checkError })}</p>
	{/if}

	<div class="kv-links">
		<button type="button" class="kv-link" disabled={busy} onclick={() => (drawer = 'address')}>
			{m.freevpn_acct_change_address()}
		</button>
		<button type="button" class="kv-link" disabled={busy} onclick={() => (drawer = 'license')}>
			{m.freevpn_acct_license_link()}
		</button>
		<button type="button" class="kv-link" disabled={busy} onclick={() => (drawer = 'alt')}>
			{m.freevpn_acct_alt_link()}
		</button>
		<button
			type="button"
			class="kv-link"
			disabled={busy || keyLocked}
			onclick={() => (confirm = 'reissue')}
		>
			{m.warpscout_reissue_btn()}
		</button>
		<button
			type="button"
			class="kv-link kv-link-danger"
			disabled={busy || keyLocked}
			onclick={() => (confirm = 'delete')}
		>
			{m.common_delete()}
		</button>
	</div>
{:else}
	<p class="kv-desc">{m.freevpn_acct_none()}</p>
	<div class="kv-actions">
		<Button variant="primary" loading={busy} onclick={register}>{m.warpscout_register_btn()}</Button>
		<Button disabled={busy} onclick={() => (drawer = 'alt')}>{m.freevpn_acct_alt_link()}</Button>
	</div>
{/if}

{#if drawer === 'address' && account}
	<WarpAddressEditor
		{account}
		targets={st.targets}
		usedIpv4={ws?.usedIpv4 ?? []}
		onclose={() => (drawer = null)}
		onchanged={() => st.reload()}
	/>
{:else if drawer === 'license' && account}
	<WarpLicenseEditor {account} onclose={() => (drawer = null)} onchanged={() => st.reload()} />
{:else if drawer === 'alt'}
	<WarpAccountAltEditor
		hasExistingAccount={!!account}
		accountKeyInUseBy={inUseBy}
		accountKeyCheckError={checkError}
		onclose={() => (drawer = null)}
		onchanged={reload}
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
