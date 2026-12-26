<script lang="ts">
	import {
		protocols,
		MAX_SIGNATURE_CHARS,
		signatureHostPresetOptions,
		type ProtocolKey,
		type SignatureHostPreset,
	} from '$lib/utils/protocols';
	import { m } from '$lib/i18n';
	import { notifyActionFailure } from '$lib/utils/failure';
	import type { ASCParams, ASCParamsExtended } from '$lib/types';
	import { isExtendedASCParams } from '$lib/utils/asc-validation';
	import { awgParamHints } from '$lib/utils/awgParamHints';
	import { Dropdown, Input, type DropdownOption } from '$lib/components/ui';

	type ASCErrorFields = Partial<Record<keyof ASCParamsExtended, string[]>>;

	let {
		params = $bindable(),
		extended = undefined,
		awg3 = false,
		errors = {},
		hints = undefined,
		signature = true,
		idPrefix = '',
	}: {
		params: ASCParams;
		extended?: boolean;
		awg3?: boolean;
		errors?: ASCErrorFields;
		hints?: Record<string, string>;
		/** Показать I1–I5: серверу они не нужны. */
		signature?: boolean;
		idPrefix?: string;
	} = $props();

	const hintMap = $derived(hints ?? awgParamHints());
	const showExtended = $derived(extended ?? isExtendedASCParams(params));

	// AWG 3.0 device params (kernel mode only). label = shown name, hint key.
	const awg3RangeFields: { key: TextKey; label: string }[] = [
		{ key: 'rekeyAfterTime', label: 'RekeyAfterTime' },
		{ key: 'rekeyTimeout', label: 'RekeyTimeout' },
		{ key: 'rejectAfterTime', label: 'RejectAfterTime' },
		{ key: 'keepaliveTimeout', label: 'KeepaliveTimeout' },
		{ key: 'maxHandshakeAttempts', label: 'MaxHandshakeAttempts' },
		{ key: 'contentPaddingAddition', label: 'ContentPaddingAddition' },
	];

	// AWG 3.1 device flags. Read-only: they arrive with an imported .conf and
	// switching RandomTrailers off on one end alone kills the tunnel.
	const AWG31_FLAGS: { key: 'randomTrailers' | 'disableCookies'; label: string }[] = [
		{
			key: 'randomTrailers',
			label: 'RandomTrailers',
		},
		{
			key: 'disableCookies',
			label: 'DisableCookies',
		},
	];
	const ext31Flags = $derived(AWG31_FLAGS.filter((f) => (params as ASCParamsExtended)[f.key]));

	let selectedProtocol = $state<ProtocolKey>('quic_initial');
	let hostPreset = $state<SignatureHostPreset>('default');
	let customDomain = $state('');
	let domainBad = $state(false);
	let generating = $state(false);
	/** Что сгенерировано последним: имя зашито в пакет, в полях его не видно. */
	let generated = $state<{ name: string; domain: string }>();

	let totalChars = $derived.by(() => {
		if (!showExtended) return 0;
		const ext = params as ASCParamsExtended;
		return (
			String(ext.i1 || '') +
			String(ext.i2 || '') +
			String(ext.i3 || '') +
			String(ext.i4 || '') +
			String(ext.i5 || '')
		).length;
	});

	let overLimit = $derived(totalChars > MAX_SIGNATURE_CHARS);

	function fieldId(name: string): string {
		return `${idPrefix}${name}`;
	}

	const protocolOptions = $derived<DropdownOption<ProtocolKey>[]>(
		Object.entries(protocols).map(([key, { name, description }]) => ({ value: key as ProtocolKey, label: name, description })),
	);

	const errorOf = (key: keyof ASCParamsExtended) => errors[key]?.join(', ');

	type NumberKey = 'jc' | 'jmin' | 'jmax' | 's1' | 's2' | 's3' | 's4';
	type TextKey = Exclude<keyof ASCParamsExtended, NumberKey | 'randomTrailers' | 'disableCookies'>;

	/** Только заполняет поля: сохраняет человек. Прежние I2–I5 не остаются. */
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
				Object.assign(params, packets);
				generated = { name: protocols[selectedProtocol].name, domain };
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

{#snippet num(key: NumberKey, name: string)}
	{@const ext = params as ASCParamsExtended}
	<!-- Пустое поле — `null`, как у `bind:value` на `type="number"`. -->
	<Input
		id={fieldId(key)}
		type="number"
		label={name}
		help={hintMap[key]}
		error={errorOf(key)}
		fullWidth
		value={String(ext[key] ?? '')}
		oninput={(v) => (ext[key] = (v === '' ? null : Number(v)) as number)}
	/>
{/snippet}

{#snippet text(key: TextKey, name: string, placeholder?: string)}
	{@const ext = params as ASCParamsExtended}
	<Input
		id={fieldId(key)}
		label={name}
		help={hintMap[key]}
		error={errorOf(key)}
		{placeholder}
		spellcheck={false}
		fullWidth
		value={ext[key] ?? ''}
		oninput={(v) => (ext[key] = v)}
	/>
{/snippet}

<div class="asc-editor">
	<section class="kv-section">
		<h2 class="kv-title">{m.asc_junk_title()}</h2>
		<p class="kv-desc">{m.asc_junk_desc()}</p>
		<div class="asc-grid">
			{@render num('jc', 'Jc')}
			{@render num('jmin', 'Jmin')}
			{@render num('jmax', 'Jmax')}
		</div>
	</section>

	<section class="kv-section">
		<h2 class="kv-title">{showExtended ? 'Padding (S1-S4)' : 'Padding (S1-S2)'}</h2>
		<p class="kv-desc">{m.asc_padding_desc()}</p>
		<div class="asc-grid">
			{@render num('s1', 'S1')}
			{@render num('s2', 'S2')}
			{#if showExtended}
				{@render num('s3', 'S3')}
				{@render num('s4', 'S4')}
			{/if}
		</div>
	</section>

	<section class="kv-section">
		<h2 class="kv-title">{m.asc_headers_title()}</h2>
		<p class="kv-desc">{m.asc_headers_desc()}</p>
		<div class="asc-grid">
			{@render text('h1', 'H1')}
			{@render text('h2', 'H2')}
			{@render text('h3', 'H3')}
			{@render text('h4', 'H4')}
		</div>
	</section>

	{#if showExtended && signature}
		<section class="kv-section">
			<h2 class="kv-title">{m.asc_signature_title()}</h2>
			<p class="kv-desc">{m.asc_signature_desc()}</p>

			<form
				class="kv-fields"
				onsubmit={(e) => {
					e.preventDefault();
					void generate();
				}}
			>
				<Dropdown label={m.asc_mode_protocol()} bind:value={selectedProtocol} options={protocolOptions} fullWidth />
				<Dropdown
					label={m.protocols_host_preset_label()}
					bind:value={hostPreset}
					options={signatureHostPresetOptions()}
					fullWidth
				/>
				{#if hostPreset === 'custom'}
					<Input
						id={fieldId('customDomain')}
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
					<button type="submit" class="kv-link" disabled={generating}>{m.common_generate()}</button>
					<span class="kv-muted" role="status">{generated ? m.asc_signature_generated_domain(generated) : ''}</span>
				</div>
			</form>

			<div class="kv-fields">
				{@render text('i1', 'I1', m.asc_signature_required({ field: 'I1' }))}
				{@render text('i2', 'I2', 'I2')}
				{@render text('i3', 'I3', 'I3')}
				{@render text('i4', 'I4', 'I4')}
				{@render text('i5', 'I5', 'I5')}
			</div>

			<div class="size-indicator" class:over-limit={overLimit}>
				{m.asc_size_chars({ total: totalChars, max: MAX_SIGNATURE_CHARS })}
				{#if overLimit}
					<span class="size-error">{m.asc_size_over_limit()}</span>
				{/if}
			</div>
		</section>
	{/if}

	{#if awg3}
		<section class="kv-section">
			<h2 class="kv-title">AmneziaWG 3.0</h2>
			<p class="kv-desc">
				{m.asc_awg3_full_note_before()}
				<code>min-max</code> {m.asc_awg3_full_note_after()}
			</p>

			<div class="kv-fields">
				{@render text('headerProtectionKey', 'HeaderProtectionKey', m.asc_header_key_placeholder())}
				<div class="asc-grid">
					{#each awg3RangeFields as f (f.key)}
						{@render text(f.key, f.label, m.asc_timer_placeholder())}
					{/each}
				</div>
			</div>
		</section>
	{/if}

	{#if ext31Flags.length > 0}
		<section class="kv-section">
			<h2 class="kv-title">AmneziaWG 3.1</h2>
			<p class="kv-desc">
				{m.asc_awg31_note()}
			</p>

			{#each ext31Flags as f (f.key)}
				<div class="kv-row">
					<span class="kv-label">{f.label}</span>
					<span class="kv-value">{m.asc_flag_enabled()}</span>
				</div>
				<p class="kv-desc">{f.key === 'randomTrailers' ? m.asc_note_random_trailers() : m.asc_note_disable_cookies()}</p>
			{/each}
		</section>
	{/if}
</div>

<style>
	.asc-editor {
		display: flex;
		flex-direction: column;
	}

	.asc-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(160px, 100%), 1fr));
		align-items: start;
		gap: 8px 12px;
	}

	.size-indicator {
		font-size: 12px;
		color: var(--color-text-muted);
		margin-top: 4px;
	}

	.size-indicator.over-limit {
		color: var(--color-error);
		font-weight: 500;
	}

	.size-error {
		font-weight: 600;
	}
</style>
