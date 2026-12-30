<script lang="ts">
	import { MAX_SIGNATURE_CHARS } from '$lib/utils/protocols';
	import { m } from '$lib/i18n';
	import type { ASCParams, ASCParamsExtended } from '$lib/types';
	import { isExtendedASCParams } from '$lib/utils/asc-validation';
	import { awgParamHints } from '$lib/utils/awgParamHints';
	import HelpTitle from '$lib/components/ui/HelpTitle.svelte';
	import AscField from './AscField.svelte';
	import SignatureGenerator from './SignatureGenerator.svelte';

	type ASCErrorFields = Partial<Record<keyof ASCParamsExtended, string[]>>;

	let {
		params = $bindable(),
		extended = undefined,
		awg3 = false,
		errors = {},
		hints = undefined,
		forServer = false,
		idPrefix = '',
	}: {
		params: ASCParams;
		extended?: boolean;
		awg3?: boolean;
		errors?: ASCErrorFields;
		hints?: Record<string, string>;
		/** Маскировка сервера: без I1–I5 (у каждого клиента свои), пустой ключ — прежний. */
		forServer?: boolean;
		idPrefix?: string;
	} = $props();

	const hintMap = $derived(hints ?? awgParamHints());
	const showExtended = $derived(extended ?? isExtendedASCParams(params));

	// AWG 3.0 device params (kernel mode only). label = shown name, hint key.
	const awg3RangeFields: { key: TextKey; label: string; placeholder?: () => string }[] = [
		{ key: 'rekeyAfterTime', label: 'RekeyAfterTime' },
		{ key: 'rekeyTimeout', label: 'RekeyTimeout' },
		{ key: 'rejectAfterTime', label: 'RejectAfterTime' },
		{ key: 'keepaliveTimeout', label: 'KeepaliveTimeout' },
		{ key: 'maxHandshakeAttempts', label: 'MaxHandshakeAttempts', placeholder: m.asc_attempts_placeholder },
		{ key: 'contentPaddingAddition', label: 'ContentPaddingAddition', placeholder: m.asc_bytes_placeholder },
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

	const errorOf = (key: keyof ASCParamsExtended) => errors[key]?.join(', ');

	type NumberKey = 'jc' | 'jmin' | 'jmax' | 's1' | 's2' | 's3' | 's4';
	type TextKey = Exclude<keyof ASCParamsExtended, NumberKey | 'randomTrailers' | 'disableCookies'>;
</script>

{#snippet num(key: NumberKey, name: string)}
	{@const ext = params as ASCParamsExtended}
	<AscField id={fieldId(key)} name={key} label={name} number help={hintMap[key]} error={errorOf(key)} value={ext[key]} oninput={(v) => (ext[key] = v)} />
{/snippet}

{#snippet text(key: TextKey, name: string, placeholder?: string)}
	{@const ext = params as ASCParamsExtended}
	<AscField id={fieldId(key)} name={key} label={name} help={hintMap[key]} error={errorOf(key)} {placeholder} value={ext[key]} oninput={(v) => (ext[key] = v)} />
{/snippet}

<div class="asc-editor">
	<section class="kv-section">
		<HelpTitle title={m.asc_junk_title()} help={m.asc_junk_desc()} />
		<div class="asc-grid">
			{@render num('jc', 'Jc')}
			{@render num('jmin', 'Jmin')}
			{@render num('jmax', 'Jmax')}
		</div>
	</section>

	<section class="kv-section">
		<HelpTitle title={m.asc_padding_title({ fields: showExtended ? 'S1-S4' : 'S1-S2' })} help={m.asc_padding_desc()} />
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
		<HelpTitle title={m.asc_headers_title()} help={m.asc_headers_desc()} />
		<div class="asc-grid">
			{@render text('h1', 'H1')}
			{@render text('h2', 'H2')}
			{@render text('h3', 'H3')}
			{@render text('h4', 'H4')}
		</div>
	</section>

	{#if showExtended && !forServer}
		<section class="kv-section">
			<HelpTitle title={m.asc_signature_title()} help={m.asc_signature_desc()} />

			<SignatureGenerator {idPrefix} onpackets={(packets) => Object.assign(params, packets)} />

			<div class="kv-fields">
				{@render text('i1', 'I1', 'I1')}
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
				<code>min-max</code>. {m.asc_awg3_full_note_after()}
			</p>

			<div class="kv-fields">
				{@render text('headerProtectionKey', 'HeaderProtectionKey', forServer ? m.m_awgserver_key_kept() : m.asc_header_key_placeholder())}
				<div class="asc-grid">
					{#each awg3RangeFields as f (f.key)}
						{@render text(f.key, f.label, (f.placeholder ?? m.asc_timer_placeholder)())}
					{/each}
				</div>
			</div>
		</section>
	{/if}

	{#if ext31Flags.length > 0}
		<section class="kv-section">
			<h2 class="kv-title">AmneziaWG 3.1</h2>
			<p class="kv-desc">
				{forServer ? m.m_awgserver_flags_note() : m.asc_awg31_note()}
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
