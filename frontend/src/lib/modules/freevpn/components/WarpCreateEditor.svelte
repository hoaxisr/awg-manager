<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, EditorShell, Input, RadioGroup, Toggle, type DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { applyTunnel, type ProtocolKind, type TargetMode } from '../api';
	import { licenseWarningMessage, warpErrorCause } from '../errors';
	import type { FreeVpnWarpState } from '../state.svelte';
	import {
		awg3SummaryTag,
		isValidEndpoint,
		modeLabel,
		parseTunnelIpv4,
		signatureProfileLabel,
	} from '../warpForms';
	import WarpIpv4Notice from './WarpIpv4Notice.svelte';

	interface Props {
		st: FreeVpnWarpState;
		ondone: () => Promise<void>;
		onclose: () => void;
	}

	let { st, ondone, onclose }: Props = $props();

	const accountAddressV4 = $derived(st.data?.account?.addressV4 ?? '172.16.0.2');
	const globalAwg = $derived(st.data?.config.awg);
	const obfuscationSources = $derived(st.obfuscationSources);

	const initialAddress = untrack(() => st.data?.account?.addressV4 || '172.16.0.2');
	let endpoint = $state('');
	let name = $state('WARP');
	let addressV4 = $state(initialAddress);
	let mode = $state<TargetMode>('kernel');
	let protocol = $state<ProtocolKind>('awg');
	let obfSourceKey = $state('');
	let reuseAccount = $state(false);
	let applying = $state(false);

	const modeOptions = $derived<{ value: TargetMode; label: string }[]>([
		{ value: 'kernel', label: modeLabel('kernel') },
		{ value: 'native', label: modeLabel('native') },
	]);
	const protocolOptions: { value: ProtocolKind; label: string }[] = [
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WG' },
	];
	const obfOptions = $derived<DropdownOption[]>([
		{
			value: '',
			label: m.warpscout_modal_obf_global({
				label: `${signatureProfileLabel(globalAwg?.signatureProfile)} · Jc ${globalAwg?.jc ?? 0}${awg3SummaryTag(globalAwg) ? ` · ${awg3SummaryTag(globalAwg)}` : ''}`,
			}),
		},
		...obfuscationSources.map((s) => {
			const tag = awg3SummaryTag(s.awg);
			return {
				value: `${s.mode}:${s.id}`,
				label: `${s.name}${s.iface ? ` (${s.iface})` : ''} · Jc ${s.awg.jc}${tag ? ` · ${tag}` : ''}`,
			};
		}),
	]);

	const selectedObf = $derived(
		obfuscationSources.find((s) => `${s.mode}:${s.id}` === obfSourceKey),
	);
	const endpointValid = $derived(isValidEndpoint(endpoint));
	const parsedIp = $derived(parseTunnelIpv4(addressV4));
	const isNativePlainWg = $derived(mode === 'native' && protocol === 'wg');
	const dirty = $derived(
		endpoint.trim().length > 0 ||
			name !== 'WARP' ||
			addressV4 !== initialAddress ||
			mode !== 'kernel' ||
			protocol !== 'awg' ||
			obfSourceKey !== '' ||
			reuseAccount,
	);

	async function submit(): Promise<void> {
		if (!endpointValid || !parsedIp || isNativePlainWg) return;
		applying = true;
		try {
			const res = await applyTunnel({
				action: 'create',
				endpoint: endpoint.trim(),
				mode,
				name: name.trim() || undefined,
				addressV4: parsedIp.normalized,
				protocol,
				awg: protocol === 'awg' && selectedObf ? selectedObf.awg : undefined,
				reuseAccount: reuseAccount || undefined,
			});
			const created = res.name || res.tunnelId || name;
			notifications.success(
				res.accountReused
					? m.warpscout_created_reused_ok({ name: created })
					: m.warpscout_created_ok({ name: created }),
			);
			for (const warn of res.warnings) {
				notifications.warning(
					m.warpscout_created_license_warn({ name: created, reason: licenseWarningMessage(warn) }),
				);
			}
			onclose();
			await ondone();
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_create(), warpErrorCause(e));
		} finally {
			applying = false;
		}
	}
</script>

<EditorShell
	title={m.warpscout_modal_create_title()}
	description={m.freevpn_drawer_desc_create()}
	{dirty}
	locked={applying}
	{onclose}
>
	<div class="create-form">
		<Input
			label={m.m_freevpn_endpoint_label()}
			help={m.m_freevpn_endpoint_hint()}
			id="freevpn-create-endpoint"
			type="text"
			placeholder="162.159.192.1:2408"
			spellcheck={false}
			autocomplete="off"
			fullWidth
			required
			error={endpoint.trim() && !endpointValid ? m.m_freevpn_endpoint_invalid() : undefined}
			bind:value={endpoint}
		/>
		<Input
			label={m.warpscout_field_name()}
			id="freevpn-create-name"
			type="text"
			autocomplete="off"
			fullWidth
			maxlength={64}
			bind:value={name}
		/>

		<details class="kv-more">
			<summary>{m.tunnel_edit_advanced()}</summary>
			<div class="more-fields">
				<Input
					label={m.warpscout_acct_ipv4()}
					id="freevpn-create-ipv4"
					type="text"
					placeholder={accountAddressV4}
					autocomplete="off"
					fullWidth
					maxlength={20}
					bind:value={addressV4}
				/>
				<RadioGroup
					label={m.warpscout_field_tunnel_mode()}
					name="freevpn-create-mode"
					value={mode}
					options={modeOptions}
					onchange={(v) => (mode = v)}
				/>
				<RadioGroup
					label={m.warpscout_field_protocol()}
					name="freevpn-create-protocol"
					value={protocol}
					options={protocolOptions}
					onchange={(v) => (protocol = v)}
				/>
				{#if protocol === 'awg' && obfuscationSources.length > 0}
					<Dropdown
						label={m.warpscout_modal_obf_label()}
						value={obfSourceKey}
						options={obfOptions}
						fullWidth
						onchange={(v) => (obfSourceKey = v)}
					/>
				{/if}
				<div class="stack">
					<Toggle
						checked={reuseAccount}
						size="sm"
						spinner="none"
						label={m.warpscout_reuse_acct_create()}
						help={m.m_freevpn_reuse_acct_hint()}
						onchange={(v) => (reuseAccount = v)}
					/>
					{#if reuseAccount}
						<p class="field-callout-warn">{m.freevpn_reuse_acct_warn()}</p>
					{/if}
				</div>
			</div>
		</details>

		<WarpIpv4Notice
			value={addressV4}
			targets={st.targets}
			usedIpv4={st.usedIpv4}
			onsuggest={(ip) => (addressV4 = ip)}
		/>
		{#if isNativePlainWg}
			<p class="field-callout-warn">{m.warpscout_modal_native_wg_warn()}</p>
		{/if}
	</div>

	{#snippet actions(cancel)}
		<Button
			variant="primary"
			loading={applying}
			disabled={!endpointValid || !parsedIp || isNativePlainWg}
			onclick={submit}
		>
			{m.common_create()}
		</Button>
		<Button variant="ghost" onclick={cancel} disabled={applying}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.create-form {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.more-fields {
		display: flex;
		flex-direction: column;
		gap: 16px;
		margin-top: 12px;
	}
	.kv-more {
		margin-top: 0;
	}
	.stack {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
</style>
