<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, EditorShell, Input, RadioGroup } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { exportWarpConf, type ProtocolKind } from '../api';
	import { warpErrorCause } from '../errors';
	import { isValidEndpoint, parseMtuInput } from '../warpForms';

	interface Props {
		onclose: () => void;
	}

	let { onclose }: Props = $props();

	let endpoint = $state('');
	let protocol = $state<ProtocolKind>('awg');
	let mtu = $state('');
	let exporting = $state(false);

	const protocolOptions: { value: ProtocolKind; label: string }[] = [
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WG' },
	];

	const endpointValid = $derived(isValidEndpoint(endpoint));
	const parsedMtu = $derived(parseMtuInput(mtu));
	const dirty = $derived(endpoint.trim().length > 0 || mtu.trim().length > 0 || protocol !== 'awg');

	async function submit(): Promise<void> {
		if (!endpointValid || !parsedMtu.ok) return;
		exporting = true;
		try {
			const res = await exportWarpConf({
				endpoint: endpoint.trim(),
				protocol,
				mtu: parsedMtu.value,
			});
			const filename = res.filename || 'warp.conf';
			const url = URL.createObjectURL(new Blob([res.content], { type: 'text/plain;charset=utf-8' }));
			const a = document.createElement('a');
			a.href = url;
			a.download = filename;
			document.body.appendChild(a);
			a.click();
			a.remove();
			URL.revokeObjectURL(url);
			notifications.success(m.warpscout_exported_conf_ok({ filename }));
			onclose();
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_export(), warpErrorCause(e));
		} finally {
			exporting = false;
		}
	}
</script>

<EditorShell
	title={m.m_freevpn_export_title()}
	description={m.m_freevpn_export_desc()}
	{dirty}
	locked={exporting}
	{onclose}
>
	<div class="export-form">
		<Input
			label={m.m_freevpn_endpoint_label()}
			help={m.m_freevpn_endpoint_hint()}
			id="freevpn-export-endpoint"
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
			name="freevpn-export-protocol"
			value={protocol}
			options={protocolOptions}
			onchange={(v) => (protocol = v)}
		/>
		<Input
			label={m.m_freevpn_mtu_label()}
			id="freevpn-export-mtu"
			type="number"
			min="576"
			max="1500"
			placeholder="1280"
			error={parsedMtu.ok ? undefined : m.m_freevpn_mtu_invalid()}
			bind:value={mtu}
		/>
	</div>

	{#snippet actions(cancel)}
		<Button variant="primary" loading={exporting} disabled={!endpointValid || !parsedMtu.ok} onclick={submit}>
			{m.m_freevpn_export_conf_btn()}
		</Button>
		<Button variant="ghost" onclick={cancel} disabled={exporting}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.export-form {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
</style>
