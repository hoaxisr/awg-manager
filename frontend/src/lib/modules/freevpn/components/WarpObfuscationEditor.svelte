<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, EditorShell, Input, Toggle, type DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { SignatureProfile } from '../api';
	import type { FreeVpnWarpState } from '../state.svelte';
	import {
		AWG_LIMITS,
		SIGNATURE_PROFILES,
		awg3SummaryTag,
		awgDraftEqual,
		awgDraftFromParams,
		buildAwgParams,
		isValidContentPadding,
		signatureProfileLabel,
		type AwgDraft,
	} from '../warpForms';

	interface Props {
		st: FreeVpnWarpState;
		onclose: () => void;
	}

	let { st, onclose }: Props = $props();

	// Черновик снимается один раз при открытии: фоновая инвалидация не затирает ввод (MODULES.md §6).
	const initialDraft = untrack(() => awgDraftFromParams(st.data!.config.awg));
	let draft = $state<AwgDraft>({ ...initialDraft });
	let cpFieldOpen = $state(untrack(() => Boolean(st.data!.config.awg.contentPadding.trim())));

	const obfuscationSources = $derived(st.obfuscationSources);
	const dirty = $derived(!awgDraftEqual(draft, initialDraft));
	const built = $derived(buildAwgParams(draft));
	const cpValid = $derived(isValidContentPadding(draft.contentPadding));
	const cpOn = $derived(cpFieldOpen || draft.contentPadding.trim().length > 0);
	const i1Missing = $derived(draft.signatureProfile === 'custom' && draft.i1.trim().length === 0);

	const jcError = $derived(!built.ok && built.error === 'jc_invalid' ? m.m_freevpn_validation_jc() : undefined);
	const jminError = $derived(!built.ok && built.error === 'jmin_invalid' ? m.m_freevpn_validation_jmin() : undefined);
	const jmaxError = $derived(!built.ok && built.error === 'jmax_invalid' ? m.m_freevpn_validation_jmax() : undefined);

	const signatureOptions = $derived<DropdownOption<SignatureProfile>[]>(
		SIGNATURE_PROFILES.map((s) => ({
			value: s,
			label: signatureProfileLabel(s),
		})),
	);

	const copySourceOptions = $derived<DropdownOption[]>([
		{ value: '', label: m.warpscout_awg_copy_placeholder() },
		...obfuscationSources.map((s) => {
			const tag = awg3SummaryTag(s.awg);
			return {
				value: `${s.mode}:${s.id}`,
				label: `${s.name}${s.iface ? ` (${s.iface})` : ''} · Jc ${s.awg.jc}${tag ? ` · ${tag}` : ''}`,
			};
		}),
	]);

	function applyObfSource(key: string): void {
		if (!key) return;
		const src = obfuscationSources.find((s) => `${s.mode}:${s.id}` === key);
		if (!src) return;
		draft = awgDraftFromParams(src.awg);
		cpFieldOpen = Boolean(src.awg.contentPadding.trim());
	}

	function changeSignatureProfile(profile: SignatureProfile): void {
		if (profile === 'none') {
			draft = { ...draft, signatureProfile: 'none', i1: '', i2: '', i3: '', i4: '', i5: '' };
		} else {
			draft = { ...draft, signatureProfile: 'custom' };
		}
	}

	function toggleContentPadding(checked: boolean): void {
		cpFieldOpen = checked;
		draft = {
			...draft,
			contentPadding: checked ? draft.contentPadding.trim() || '10-100' : '',
		};
	}

	async function save(): Promise<void> {
		if (!dirty || !built.ok) return;
		if (await st.saveConfig({ awg: built.value })) {
			notifications.success(m.warpscout_awg_saved());
			onclose();
		}
	}
</script>

<EditorShell
	title={m.warpscout_awg_pop_title()}
	description={m.freevpn_drawer_desc_obf()}
	{dirty}
	locked={st.saving}
	{onclose}
>
	<div class="obf-form">
		{#if obfuscationSources.length > 0}
			<Dropdown
				label={m.warpscout_awg_copy_label()}
				value=""
				options={copySourceOptions}
				fullWidth
				onchange={applyObfSource}
			/>
		{/if}

		<Dropdown
			label={m.warpscout_awg_sig_label()}
			help={m.m_freevpn_sig_only_custom_hint()}
			value={draft.signatureProfile}
			options={signatureOptions}
			fullWidth
			onchange={changeSignatureProfile}
		/>

		{#if draft.signatureProfile === 'custom'}
			<div class="packet-fields">
				<Input
					label={m.m_freevpn_i_packet_label({ slot: 'I1' })}
					id="freevpn-awg-i1"
					type="text"
					spellcheck={false}
					autocomplete="off"
					fullWidth
					required
					error={i1Missing ? m.m_freevpn_i1_required() : undefined}
					bind:value={draft.i1}
				/>
				<Input
					label={m.m_freevpn_i_packet_label({ slot: 'I2' })}
					id="freevpn-awg-i2"
					type="text"
					spellcheck={false}
					autocomplete="off"
					fullWidth
					bind:value={draft.i2}
				/>
				<Input
					label={m.m_freevpn_i_packet_label({ slot: 'I3' })}
					id="freevpn-awg-i3"
					type="text"
					spellcheck={false}
					autocomplete="off"
					fullWidth
					bind:value={draft.i3}
				/>
				<Input
					label={m.m_freevpn_i_packet_label({ slot: 'I4' })}
					id="freevpn-awg-i4"
					type="text"
					spellcheck={false}
					autocomplete="off"
					fullWidth
					bind:value={draft.i4}
				/>
				<Input
					label={m.m_freevpn_i_packet_label({ slot: 'I5' })}
					id="freevpn-awg-i5"
					type="text"
					spellcheck={false}
					autocomplete="off"
					fullWidth
					bind:value={draft.i5}
				/>
			</div>
		{/if}

		<div class="awg-nums">
			<Input
				label="Jc"
				id="freevpn-awg-jc"
				type="number"
				min={String(AWG_LIMITS.jc.min)}
				max={String(AWG_LIMITS.jc.max)}
				error={jcError}
				bind:value={draft.jc}
			/>
			<Input
				label="Jmin"
				id="freevpn-awg-jmin"
				type="number"
				min={String(AWG_LIMITS.jmin.min)}
				max={String(AWG_LIMITS.jmin.max)}
				error={jminError}
				bind:value={draft.jmin}
			/>
			<Input
				label="Jmax"
				id="freevpn-awg-jmax"
				type="number"
				min={String(AWG_LIMITS.jmax.min)}
				max={String(AWG_LIMITS.jmax.max)}
				error={jmaxError}
				bind:value={draft.jmax}
			/>
		</div>

		<div class="awg3-box">
			<span class="awg3-title">{m.warpscout_awg3_section()}</span>
			<Toggle
				checked={draft.timingJitter}
				size="sm"
				spinner="none"
				label={m.warpscout_awg3_jitter_label()}
				onchange={(checked) => (draft = { ...draft, timingJitter: checked })}
			/>
			<Toggle
				checked={cpOn}
				size="sm"
				spinner="none"
				label={m.warpscout_awg3_padding_label()}
				onchange={toggleContentPadding}
			/>
			{#if cpOn}
				<Input
					id="freevpn-awg-padding"
					maxlength={11}
					placeholder={m.warpscout_awg3_padding_placeholder()}
					spellcheck={false}
					autocomplete="off"
					fullWidth
					value={draft.contentPadding}
					error={cpValid ? undefined : m.warpscout_awg3_padding_invalid()}
					oninput={(val) => {
						if (val.trim()) cpFieldOpen = true;
						draft = { ...draft, contentPadding: val };
					}}
				/>
			{/if}
		</div>

		<div class="awg3-box">
			<span class="awg3-title">{m.warpscout_awg31_section()}</span>
			<Toggle
				checked={draft.disableCookies}
				size="sm"
				spinner="none"
				label={m.warpscout_awg31_cookies_label()}
				onchange={(checked) => (draft = { ...draft, disableCookies: checked })}
			/>
			<Toggle
				checked={draft.randomTrailers}
				size="sm"
				spinner="none"
				label={m.warpscout_awg31_trailers_label()}
				onchange={(checked) => (draft = { ...draft, randomTrailers: checked })}
			/>
			{#if draft.randomTrailers}
				<p class="field-callout-warn">{m.warpscout_awg31_warp_warn()}</p>
			{/if}
		</div>
	</div>

	{#snippet actions(cancel)}
		<Button variant="primary" loading={st.saving} disabled={!dirty || !built.ok} onclick={save}>
			{m.common_save()}
		</Button>
		<Button variant="ghost" disabled={st.saving} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.obf-form {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.packet-fields {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}
	.awg-nums {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 0.5rem;
	}
	.awg3-box {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}
	.awg3-title {
		font-size: 14px;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	@media (max-width: 520px) {
		.awg-nums {
			grid-template-columns: 1fr;
		}
	}
</style>
