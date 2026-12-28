<!-- Генератор I1–I5: протокол, имя в пакете и «Сгенерировать». Только отдаёт пакеты: сохраняет человек. -->
<script lang="ts">
	import {
		protocols,
		signatureHostPresetOptions,
		type ProtocolKey,
		type SignatureHostPreset,
		type SignaturePackets,
	} from '$lib/utils/protocols';
	import { m } from '$lib/i18n';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { Button, Dropdown, Input, type DropdownOption } from '$lib/components/ui';

	interface Props {
		onpackets: (packets: SignaturePackets) => void;
		idPrefix?: string;
	}

	let { onpackets, idPrefix = '' }: Props = $props();

	let selectedProtocol = $state<ProtocolKey>('quic_initial');
	let hostPreset = $state<SignatureHostPreset>('default');
	let customDomain = $state('');
	let domainBad = $state(false);
	let generating = $state(false);
	/** Что сгенерировано последним: имя зашито в пакет, в полях его не видно. */
	let generated = $state<{ name: string; domain: string }>();

	const protocolOptions = $derived<DropdownOption<ProtocolKey>[]>(
		Object.entries(protocols).map(([key, { name, description }]) => ({ value: key as ProtocolKey, label: name, description })),
	);

	async function generate() {
		if (generating) return;
		generating = true;
		domainBad = false;
		generated = undefined;
		try {
			const { generateSignature, SignatureDomainError } = await import('$lib/signature');
			try {
				const { domain, packets } = generateSignature(selectedProtocol, {
					hostPreset,
					domain: hostPreset === 'custom' ? customDomain : undefined,
				});
				generated = { name: protocols[selectedProtocol].name, domain };
				onpackets(packets);
			} catch (e) {
				if (!(e instanceof SignatureDomainError)) throw e;
				domainBad = true;
			}
		} catch (e) {
			notifyActionFailure(m.asc_generate_failed(), e);
		} finally {
			generating = false;
		}
	}
</script>

<form
	class="kv-fields"
	onsubmit={(e) => {
		e.preventDefault();
		void generate();
	}}
>
	<Dropdown label={m.asc_mode_protocol()} bind:value={selectedProtocol} options={protocolOptions} fullWidth />
	<Dropdown label={m.protocols_host_preset_label()} bind:value={hostPreset} options={signatureHostPresetOptions()} fullWidth />
	{#if hostPreset === 'custom'}
		<Input
			id="{idPrefix}customDomain"
			label={m.protocols_host_preset_custom()}
			placeholder={m.protocols_custom_domain_placeholder()}
			hint={m.protocols_custom_domain_hint()}
			error={domainBad ? m.protocols_custom_domain_invalid() : undefined}
			spellcheck={false}
			fullWidth
			bind:value={customDomain}
			oninput={() => (domainBad = false)}
		/>
	{/if}
	<div class="kv-links">
		<Button variant="link" type="submit" disabled={generating}>{m.common_generate()}</Button>
		<span class="kv-muted" role="status">{generated ? m.asc_signature_generated_domain(generated) : ''}</span>
	</div>
</form>
