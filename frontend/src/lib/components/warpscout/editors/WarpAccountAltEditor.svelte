<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, Tabs, EditorShell } from '$lib/components/ui';
	import type { Tab } from '$lib/components/ui/tabs-model';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import WarpAccountImportForm from '../WarpAccountImportForm.svelte';
	import WarpAccountProxyForm from '../WarpAccountProxyForm.svelte';
	import { warpCause } from '../warpscoutUi';

	interface Props {
		hasExistingAccount: boolean;
		accountKeyInUseBy?: string;
		accountKeyCheckError?: string;
		onclose: () => void;
		onchanged: () => void | Promise<void>;
	}

	let {
		hasExistingAccount,
		accountKeyInUseBy = '',
		accountKeyCheckError = '',
		onclose,
		onchanged,
	}: Props = $props();

	let tab = $state<'import' | 'proxy'>('import');
	let importRaw = $state('');
	let proxyUrl = $state('');
	let relayUrl = $state('');
	let busy = $state(false);
	let confirmImport = $state(false);
	let confirmProxyRegister = $state(false);

	const viaRelay = $derived(!!relayUrl.trim());
	const keyLocked = $derived(!!accountKeyInUseBy.trim() || !!accountKeyCheckError.trim());
	const dirty = $derived(!!importRaw.trim() || !!proxyUrl.trim() || !!relayUrl.trim());
	const tabs = $derived<Tab[]>([
		{ id: 'import', label: m.warpscout_alt_tab_import() },
		{ id: 'proxy', label: m.warpscout_alt_tab_proxy() },
	]);

	async function run(action: () => Promise<unknown>, okMessage: string, failMessage: string): Promise<void> {
		busy = true;
		try {
			await action();
			notifications.success(okMessage);
			onclose();
			await onchanged();
		} catch (e) {
			notifyActionFailure(failMessage, warpCause(e));
		} finally {
			busy = false;
			confirmImport = false;
			confirmProxyRegister = false;
		}
	}

	async function doImport(): Promise<void> {
		const raw = importRaw.trim();
		if (!raw) return;
		await run(() => api.warpscoutImportAccount(raw), m.warpscout_acct_imported_ok(), m.freevpn_fail_import());
	}

	async function doProxyRegister(): Promise<void> {
		const p = proxyUrl.trim();
		const r = relayUrl.trim();
		if (!p && !r) return;
		await run(
			() => api.warpscoutRegister({ proxyUrl: p || undefined, relayUrl: r || undefined }),
			m.warpscout_acct_registered(),
			m.freevpn_fail_register(),
		);
	}

	function requestImport(): void {
		if (!importRaw.trim() || busy) return;
		if (hasExistingAccount) confirmImport = true;
		else void doImport();
	}

	function requestProxyRegister(): void {
		if ((!proxyUrl.trim() && !relayUrl.trim()) || keyLocked || busy) return;
		if (hasExistingAccount) confirmProxyRegister = true;
		else void doProxyRegister();
	}
</script>

<EditorShell
	title={m.warpscout_alt_modal_title()}
	description={m.freevpn_drawer_desc_alt()}
	{dirty}
	locked={busy || confirmImport || confirmProxyRegister}
	{onclose}
>
	<div class="alt-body">
		<Tabs {tabs} active={tab} onchange={(id) => (tab = id as 'import' | 'proxy')} />
		{#if tab === 'import'}
			<WarpAccountImportForm bind:raw={importRaw} {busy} />
		{:else}
			<WarpAccountProxyForm bind:proxyUrl bind:relayUrl {accountKeyInUseBy} {accountKeyCheckError} />
		{/if}
	</div>
	{#snippet actions(cancel)}
		{#if tab === 'import'}
			<Button variant="primary" loading={busy} disabled={!importRaw.trim()} onclick={requestImport}>
				{m.warpscout_import_btn()}
			</Button>
		{:else}
			<Button
				variant="primary"
				loading={busy}
				disabled={(!proxyUrl.trim() && !relayUrl.trim()) || keyLocked}
				onclick={requestProxyRegister}
			>
				{m.warpscout_proxy_register_btn()}
			</Button>
		{/if}
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<ConfirmModal
	open={confirmImport}
	title={m.warpscout_confirm_import_title()}
	message={accountKeyInUseBy.trim()
		? m.warpscout_confirm_import_in_use_msg({ name: accountKeyInUseBy })
		: m.warpscout_confirm_import_msg()}
	secondary={m.warpscout_confirm_import_sec()}
	confirmLabel={m.warpscout_import_btn()}
	variant="danger"
	{busy}
	onConfirm={doImport}
	onClose={() => (confirmImport = false)}
/>

<ConfirmModal
	open={confirmProxyRegister}
	title={viaRelay ? m.warpscout_confirm_relay_title() : m.warpscout_confirm_reissue_title()}
	message={viaRelay ? m.warpscout_confirm_relay_msg() : m.warpscout_confirm_reissue_msg()}
	secondary={viaRelay ? m.warpscout_confirm_import_sec() : m.warpscout_confirm_reissue_sec()}
	confirmLabel={m.warpscout_proxy_register_btn()}
	variant="danger"
	{busy}
	onConfirm={doProxyRegister}
	onClose={() => (confirmProxyRegister = false)}
/>

<style>
	.alt-body {
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
</style>
