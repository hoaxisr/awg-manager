<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button, Card, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { deleteWarpAccount, registerWarpAccount } from '../api';
	import { warpErrorCause } from '../errors';
	import type { FreeVpnWarpState } from '../state.svelte';
	import { accountTierLabel, formatUnixTime, shortId } from '../warpForms';
	import WarpAccountAltEditor from './WarpAccountAltEditor.svelte';
	import WarpAddressEditor from './WarpAddressEditor.svelte';
	import WarpLicenseEditor from './WarpLicenseEditor.svelte';

	interface Props {
		st: FreeVpnWarpState;
	}

	let { st }: Props = $props();

	let drawer = $state<'address' | 'license' | 'alt' | null>(null);
	let confirm = $state<'reissue' | 'delete' | null>(null);
	let busy = $state(false);

	const data = $derived(st.data);
	const account = $derived(data?.account ?? null);
	const fetchAvailable = $derived(data?.fetchAvailable ?? true);
	const inUseBy = $derived(st.accountKeyInUseBy);
	const keyLocked = $derived(inUseBy.length > 0);

	$effect(() => {
		if (!account && (drawer === 'address' || drawer === 'license')) drawer = null;
	});

	async function run(action: () => Promise<unknown>, okMessage: string, failMessage: string): Promise<void> {
		busy = true;
		try {
			await action();
			notifications.success(okMessage);
			confirm = null;
			await st.reloadAll();
		} catch (e) {
			notifyActionFailure(failMessage, warpErrorCause(e));
		} finally {
			busy = false;
		}
	}

	const register = () =>
		run(
			() => registerWarpAccount({ force: account !== null }),
			m.warpscout_acct_registered(),
			m.freevpn_fail_register(),
		);
	const remove = () =>
		run(
			() => deleteWarpAccount(),
			m.warpscout_acct_deleted(),
			m.freevpn_fail_delete(),
		);
</script>

<Card>
	<section class="kv-section">
		<h2 class="kv-title">{m.freevpn_acct_title()}</h2>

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
					{#if account.createdAtUnix > 0}
						<span class="kv-muted">· {m.warpscout_acct_created()} {formatUnixTime(account.createdAtUnix)}</span>
					{/if}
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
				<p class="field-callout-warn">{m.m_freevpn_acct_key_in_use_warn({ name: inUseBy })}</p>
			{/if}
			<p class="field-callout-warn">{m.m_freevpn_reissue_other_modules_warn()}</p>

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
					disabled={busy || keyLocked || !fetchAvailable}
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
			<p class="kv-desc">{m.m_freevpn_acct_none()}</p>
			<div class="kv-actions">
				<Button variant="primary" loading={busy} disabled={!fetchAvailable} onclick={register}>
					{m.warpscout_register_btn()}
				</Button>
				<Button disabled={busy} onclick={() => (drawer = 'alt')}>{m.freevpn_acct_alt_link()}</Button>
			</div>
		{/if}
	</section>
</Card>

{#if drawer === 'address' && account}
	<WarpAddressEditor
		{account}
		targets={st.targets}
		usedIpv4={st.usedIpv4}
		onclose={() => (drawer = null)}
		onchanged={() => st.reloadAll()}
	/>
{:else if drawer === 'license' && account}
	<WarpLicenseEditor {account} onclose={() => (drawer = null)} onchanged={() => st.reload()} />
{:else if drawer === 'alt'}
	<WarpAccountAltEditor
		hasExistingAccount={account !== null}
		accountKeyInUseBy={inUseBy}
		{fetchAvailable}
		onclose={() => (drawer = null)}
		onchanged={() => st.reloadAll()}
	/>
{/if}

<ConfirmModal
	open={confirm === 'reissue'}
	title={m.warpscout_confirm_reissue_title()}
	message={m.warpscout_confirm_reissue_msg()}
	secondary={`${m.warpscout_confirm_reissue_sec()} ${m.m_freevpn_reissue_other_modules_warn()}`}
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
	secondary={`${m.m_freevpn_confirm_del_acct_sec()} ${m.m_freevpn_reissue_other_modules_warn()}`}
	confirmLabel={m.common_delete()}
	variant="danger"
	{busy}
	onConfirm={remove}
	onClose={() => (confirm = null)}
/>
