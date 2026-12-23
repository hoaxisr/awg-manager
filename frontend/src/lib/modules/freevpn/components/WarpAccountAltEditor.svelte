<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, EditorShell, FieldHint, Input, Tabs } from '$lib/components/ui';
	import type { Tab } from '$lib/components/ui/tabs-model';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { importWarpAccount, registerWarpAccount } from '../api';
	import { warpErrorCause } from '../errors';
	import { parseRouteFields } from '../warpForms';

	interface Props {
		hasExistingAccount: boolean;
		accountKeyInUseBy?: string;
		fetchAvailable?: boolean;
		onclose: () => void;
		onchanged: () => void | Promise<void>;
	}

	let {
		hasExistingAccount,
		accountKeyInUseBy = '',
		fetchAvailable = true,
		onclose,
		onchanged,
	}: Props = $props();

	let tab = $state<'import' | 'relay'>('import');
	let importRaw = $state('');
	let relayUrl = $state('');
	let routeIfname = $state('');
	let routeDns = $state('');
	let busy = $state(false);
	let confirmImport = $state(false);
	let confirmRelay = $state(false);
	let fileInputEl = $state<HTMLInputElement | null>(null);

	const keyLocked = $derived(accountKeyInUseBy.trim().length > 0);
	const parsedRoute = $derived(parseRouteFields(routeIfname, routeDns));
	const dirty = $derived(
		importRaw.trim().length > 0 ||
			relayUrl.trim().length > 0 ||
			routeIfname.trim().length > 0 ||
			routeDns.trim().length > 0,
	);
	const tabs = $derived<Tab[]>([
		{ id: 'import', label: m.warpscout_alt_tab_import() },
		{ id: 'relay', label: m.m_freevpn_alt_tab_relay() },
	]);
	const canSubmitRelay = $derived(
		fetchAvailable &&
			!keyLocked &&
			parsedRoute.ok &&
			(relayUrl.trim().length > 0 || parsedRoute.value !== undefined),
	);

	async function onFileSelected(e: Event): Promise<void> {
		const input = e.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		if (!file) return;
		try {
			importRaw = await file.text();
		} finally {
			input.value = '';
		}
	}

	async function run(action: () => Promise<unknown>, okMessage: string, failMessage: string): Promise<void> {
		busy = true;
		try {
			await action();
			notifications.success(okMessage);
			onclose();
			await onchanged();
		} catch (e) {
			notifyActionFailure(failMessage, warpErrorCause(e));
		} finally {
			busy = false;
			confirmImport = false;
			confirmRelay = false;
		}
	}

	async function doImport(): Promise<void> {
		const raw = importRaw.trim();
		if (!raw || !parsedRoute.ok) return;
		await run(
			() => importWarpAccount(raw, parsedRoute.value),
			m.warpscout_acct_imported_ok(),
			m.freevpn_fail_import(),
		);
	}

	async function doRelayRegister(): Promise<void> {
		if (!canSubmitRelay || !parsedRoute.ok) return;
		const relay = relayUrl.trim();
		await run(
			() =>
				registerWarpAccount({
					force: hasExistingAccount,
					relayUrl: relay || undefined,
					...parsedRoute.value,
				}),
			m.warpscout_acct_registered(),
			m.freevpn_fail_register(),
		);
	}

	function requestImport(): void {
		if (!importRaw.trim() || !parsedRoute.ok || busy) return;
		if (hasExistingAccount) confirmImport = true;
		else void doImport();
	}

	function requestRelayRegister(): void {
		if (!canSubmitRelay || busy) return;
		if (hasExistingAccount) confirmRelay = true;
		else void doRelayRegister();
	}
</script>

<EditorShell
	title={m.warpscout_alt_modal_title()}
	description={m.freevpn_drawer_desc_alt()}
	{dirty}
	locked={busy || confirmImport || confirmRelay}
	{onclose}
>
	<div class="alt-body">
		<Tabs {tabs} active={tab} onchange={(id) => (tab = id as 'import' | 'relay')} />
		{#if tab === 'import'}
			<input
				bind:this={fileInputEl}
				type="file"
				accept=".json,.toml,.conf,.txt"
				class="file-input-hidden"
				onchange={onFileSelected}
			/>
			<div class="alt-head-row">
				<span class="field-label-row">
					<label class="field-label" for="freevpn-import-raw">{m.warpscout_import_paste_label()}</label>
					<FieldHint
						text={m.warpscout_import_hint()}
						ariaLabel={m.ui_field_help_aria({ label: m.warpscout_import_paste_label() })}
					/>
				</span>
				<Button size="sm" variant="ghost" disabled={busy} onclick={() => fileInputEl?.click()}>
					{m.warpscout_import_file_btn()}
				</Button>
			</div>
			<textarea
				id="freevpn-import-raw"
				class="field-textarea"
				rows={7}
				placeholder={'[Interface]\nPrivateKey = ...\nAddress = 172.16.0.2/32'}
				bind:value={importRaw}
			></textarea>
		{:else}
			{#if accountKeyInUseBy.trim()}
				<p class="field-callout-warn">{m.m_freevpn_acct_key_in_use_warn({ name: accountKeyInUseBy })}</p>
			{/if}
			<Input
				label={m.warpscout_relay_url_label()}
				help={m.warpscout_relay_hint()}
				id="freevpn-relay-url"
				type="text"
				placeholder="https://warp-relay.example.com"
				autocomplete="off"
				fullWidth
				bind:value={relayUrl}
			/>
			<p class="field-callout-warn">{m.warpscout_relay_trust_warn()}</p>
		{/if}

		<details class="kv-more">
			<summary>{m.tunnel_edit_advanced()}</summary>
			<div class="route-fields">
				<Input
					label={m.m_freevpn_route_ifname_label()}
					id="freevpn-alt-ifname"
					type="text"
					placeholder="OpkgTun0"
					autocomplete="off"
					fullWidth
					bind:value={routeIfname}
				/>
				<Input
					label={m.m_freevpn_route_dns_label()}
					id="freevpn-alt-dns"
					type="text"
					placeholder="1.1.1.1, 8.8.8.8"
					autocomplete="off"
					fullWidth
					error={parsedRoute.ok ? undefined : m.m_freevpn_route_pair_invalid()}
					bind:value={routeDns}
				/>
			</div>
		</details>
	</div>

	{#snippet actions(cancel)}
		{#if tab === 'import'}
			<Button
				variant="primary"
				loading={busy}
				disabled={!importRaw.trim() || !parsedRoute.ok}
				onclick={requestImport}
			>
				{m.warpscout_import_btn()}
			</Button>
		{:else}
			<Button variant="primary" loading={busy} disabled={!canSubmitRelay} onclick={requestRelayRegister}>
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
		? m.m_freevpn_confirm_import_in_use_msg({ name: accountKeyInUseBy })
		: m.warpscout_confirm_import_msg()}
	secondary={`${m.warpscout_confirm_import_sec()} ${m.m_freevpn_reissue_other_modules_warn()}`}
	confirmLabel={m.warpscout_import_btn()}
	variant="danger"
	{busy}
	onConfirm={doImport}
	onClose={() => (confirmImport = false)}
/>

<ConfirmModal
	open={confirmRelay}
	title={relayUrl.trim() ? m.warpscout_confirm_relay_title() : m.warpscout_confirm_reissue_title()}
	message={relayUrl.trim() ? m.warpscout_confirm_relay_msg() : m.warpscout_confirm_reissue_msg()}
	secondary={`${relayUrl.trim() ? m.warpscout_confirm_import_sec() : m.warpscout_confirm_reissue_sec()} ${m.m_freevpn_reissue_other_modules_warn()}`}
	confirmLabel={m.warpscout_proxy_register_btn()}
	variant="danger"
	{busy}
	onConfirm={doRelayRegister}
	onClose={() => (confirmRelay = false)}
/>

<style>
	.alt-body {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.alt-head-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
	}
	.file-input-hidden {
		display: none;
	}
	.route-fields {
		display: flex;
		flex-direction: column;
		gap: 12px;
		margin-top: 10px;
	}
	.kv-more {
		margin-top: 0;
	}
</style>
