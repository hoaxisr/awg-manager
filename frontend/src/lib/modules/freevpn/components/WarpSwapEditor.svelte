<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { LoadError } from '$lib/components/layout';
	import { Button, Dropdown, EditorShell, Input, RadioGroup, type DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { applyTunnel, type ProtocolKind, type TunnelTarget } from '../api';
	import { warpErrorCause } from '../errors';
	import type { FreeVpnWarpState } from '../state.svelte';
	import {
		awg3SummaryTag,
		isValidEndpoint,
		modeLabel,
		signatureProfileLabel,
		targetKey,
		targetOptionDescription,
		targetSelectable,
	} from '../warpForms';

	interface Props {
		st: FreeVpnWarpState;
		initialTunnel?: TunnelTarget | null;
		ondone: () => Promise<void>;
		onclose: () => void;
	}

	let { st, initialTunnel = null, ondone, onclose }: Props = $props();

	const targets = $derived(st.targets);
	const globalAwg = $derived(st.data?.config.awg);
	const autoRename = $derived(st.data?.config.autoRename !== false);

	const options = $derived.by((): DropdownOption[] =>
		[...targets]
			.sort((a, b) => Number(targetSelectable(b)) - Number(targetSelectable(a)))
			.map((t) => ({
				value: targetKey(t.mode, t.id),
				label: `${t.name}${t.iface ? ` (${t.iface})` : ''}`,
				description: targetOptionDescription(t),
				disabled: !targetSelectable(t),
				group: modeLabel(t.mode),
			})),
	);
	const anyTarget = $derived(targets.some(targetSelectable));

	const initialTargetKey = untrack(() => {
		if (initialTunnel && targetSelectable(initialTunnel)) {
			return targetKey(initialTunnel.mode, initialTunnel.id);
		}
		const first = st.targets.find(targetSelectable);
		return first ? targetKey(first.mode, first.id) : '';
	});

	let target = $state(initialTargetKey);
	let endpoint = $state('');
	let protocol = $state<ProtocolKind>('awg');
	let applying = $state(false);

	const protocolOptions: { value: ProtocolKind; label: string }[] = [
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WG' },
	];

	const selectedTarget = $derived(targets.find((t) => targetKey(t.mode, t.id) === target));
	const endpointValid = $derived(isValidEndpoint(endpoint));
	const protoIncompatible = $derived(protocol === 'wg' && selectedTarget?.mode === 'native');
	const dirty = $derived(target !== initialTargetKey || endpoint.trim().length > 0 || protocol !== 'awg');

	async function submit(): Promise<void> {
		const t = selectedTarget;
		if (!t || !endpointValid || protoIncompatible) return;
		applying = true;
		try {
			await applyTunnel({
				action: 'swap',
				endpoint: endpoint.trim(),
				mode: t.mode,
				targetId: t.id,
				protocol,
			});
			notifications.success(m.warpscout_swapped_ok({ name: t.name, endpoint: endpoint.trim() }));
			onclose();
			await ondone();
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_swap(), warpErrorCause(e));
		} finally {
			applying = false;
		}
	}
</script>

<EditorShell
	title={m.warpscout_modal_swap_title()}
	description={m.freevpn_drawer_desc_swap()}
	{dirty}
	locked={applying}
	{onclose}
>
	<div class="editor-form">
		{#if st.targetsError}
			<LoadError title={m.freevpn_targets_failed()} error={st.targetsError} onretry={() => st.reloadTargets()} />
		{:else if targets.length === 0}
			<p class="field-callout-warn">{m.warpscout_no_tunnels()}</p>
		{:else}
			<Dropdown
				label={m.warpscout_field_tunnel()}
				value={target}
				{options}
				fullWidth
				onchange={(v) => (target = v)}
			/>
			{#if !anyTarget}
				<p class="field-callout-warn">{m.warpscout_no_warp_tunnels()}</p>
			{/if}
		{/if}

		<Input
			label={m.m_freevpn_endpoint_label()}
			help={m.m_freevpn_endpoint_hint()}
			id="freevpn-swap-endpoint"
			type="text"
			placeholder="162.159.192.1:2408"
			spellcheck={false}
			autocomplete="off"
			fullWidth
			required
			error={endpoint.trim() && !endpointValid ? m.m_freevpn_endpoint_invalid() : undefined}
			bind:value={endpoint}
		/>

		<RadioGroup
			label={m.warpscout_field_protocol()}
			name="freevpn-swap-protocol"
			value={protocol}
			options={protocolOptions}
			onchange={(v) => (protocol = v)}
		/>

		{#if protoIncompatible}
			<p class="field-callout-warn">{m.m_freevpn_swap_native_wg_incompatible()}</p>
		{/if}
		{#if !autoRename && selectedTarget}
			<p class="kv-muted">{m.warpscout_swap_autorename_off({ name: selectedTarget.name })}</p>
		{/if}

		<details class="kv-more">
			<summary>{m.tunnel_edit_advanced()}</summary>
			{#if protocol === 'wg'}
				<p class="kv-muted">{m.warpscout_swap_obf_wg()}</p>
			{:else if globalAwg}
				{@const awg3Tag = awg3SummaryTag(globalAwg)}
				<p class="kv-muted">
					{m.warpscout_swap_obf_awg({
						profile: signatureProfileLabel(globalAwg.signatureProfile),
						jc: String(globalAwg.jc),
						jmin: String(globalAwg.jmin),
						jmax: String(globalAwg.jmax),
					})}{#if awg3Tag} · {awg3Tag}{/if}
				</p>
			{/if}
		</details>
	</div>

	{#snippet actions(cancel)}
		<Button
			variant="primary"
			loading={applying}
			disabled={!target || !anyTarget || !endpointValid || protoIncompatible}
			onclick={submit}
		>
			{m.warpscout_swap_btn()}
		</Button>
		<Button variant="ghost" onclick={cancel} disabled={applying}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.editor-form {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.kv-more {
		margin-top: 0;
	}
	.editor-form .kv-muted {
		margin: 0;
	}
</style>
