<!-- «Маскировка»: вид, лишние пакеты и настройки AmneziaWG 3.x. Пишется в туннель и в настройки новых. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { ChevronDown, ChevronUp } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import AscField from '$lib/components/asc/AscField.svelte';
	import { Button, Dropdown, FormToggle, Input } from '$lib/components/ui';
	import type { AwgParams, TunnelMasking } from './api';
	import DraftDrawer from './DraftDrawer.svelte';
	import { apiErrorMessage } from './errors';
	import { KIND_OPTIONS } from './masking';
	import { saveMasking } from './maskingApi';
	import StateNotice from './StateNotice.svelte';
	import type { FreeVpnState } from './state.svelte';

	interface Props {
		st: FreeVpnState;
		tunnelId: string;
		onsearch: () => void;
		onclose: () => void;
	}

	let { st, tunnelId, onsearch, onclose }: Props = $props();

	const PACKETS = ['i1', 'i2', 'i3', 'i4', 'i5'] as const;
	const NUMBERS = ['jc', 'jmin', 'jmax'] as const;

	// Правится копия, снятая при открытии: перечитывание туннелей ввод не затирает.
	const initial = untrack(() => st.masking.find((x) => x.id === tunnelId)?.awg ?? st.data!.config.awg);
	let draft = $state<AwgParams>({ ...initial });
	let picking = $state(false);
	let advanced = $state(false);
	let saving = $state(false);
	let error = $state.raw<unknown>(null);

	const sources = $derived(st.masking.filter((x) => x.id !== tunnelId));
	const dirty = $derived(JSON.stringify(draft) !== JSON.stringify(initial));
	const invalid = $derived(NUMBERS.some((k) => !Number.isInteger(draft[k]) || draft[k] < 0));

	/** Пакеты подобранного вида модуль соберёт сам; прежнему виду остаются его пакеты. */
	function setKind(signatureProfile: AwgParams['signatureProfile']): void {
		const from = signatureProfile === initial.signatureProfile ? initial : signatureProfile === 'custom' ? draft : null;
		draft = { ...draft, signatureProfile, ...Object.fromEntries(PACKETS.map((k) => [k, from?.[k] ?? ''])) };
	}

	function take(source: TunnelMasking | undefined): void {
		if (source) draft = { ...source.awg };
	}

	async function save(): Promise<void> {
		saving = true;
		error = null;
		try {
			await saveMasking(tunnelId, { awg: draft });
			onclose();
			void st.reload();
			void st.reloadTunnels();
		} catch (e) {
			error = e;
		} finally {
			saving = false;
		}
	}
</script>

{#snippet number(key: (typeof NUMBERS)[number], label: string, hint = '')}
	<Input
		type="number"
		{label}
		{hint}
		min="0"
		value={Number.isNaN(draft[key]) ? '' : String(draft[key])}
		disabled={saving}
		fullWidth
		oninput={(v) => (draft = { ...draft, [key]: v === '' ? NaN : Number(v) })}
	/>
{/snippet}

<DraftDrawer open title={m.m_freevpn_mask()} {dirty} {saving} saveDisabled={invalid} onsave={save} {onclose}>
	<p class="kv-muted">{m.m_freevpn_mask_desc()}</p>
	<div class="kv-links links">
		<Button variant="link" disabled={saving} onclick={onsearch}>{m.m_freevpn_mask_search()}</Button>
		{#if sources.length > 0}
			<Button variant="link" disabled={saving} ariaExpanded={picking} onclick={() => (picking = !picking)}>{m.m_freevpn_mask_take()}</Button>
		{/if}
	</div>
	{#if picking}
		<Dropdown
			label={m.m_freevpn_mask_take_from()}
			value=""
			placeholder={m.m_freevpn_mask_take_pick()}
			options={sources.map((s) => ({ value: s.id, label: s.name }))}
			disabled={saving}
			fullWidth
			onchange={(id) => take(sources.find((s) => s.id === id))}
		/>
	{/if}
	<Dropdown label={m.m_freevpn_mask_like()} value={draft.signatureProfile} options={KIND_OPTIONS()} disabled={saving} fullWidth onchange={setKind} />
	{#if draft.signatureProfile === 'custom'}
		{#each PACKETS as key (key)}
			<AscField id="mask-{key}" name={key} label={key.toUpperCase()} value={draft[key]} oninput={(v) => (draft = { ...draft, [key]: v })} />
		{/each}
	{/if}
	<h4 class="editor-group-title">{m.m_freevpn_mask_junk()}</h4>
	{@render number('jc', m.m_freevpn_mask_count(), m.m_freevpn_mask_count_hint())}
	<div class="sizes">
		{@render number('jmin', m.m_freevpn_mask_size_from())}
		{@render number('jmax', m.m_freevpn_mask_size_to())}
	</div>
	<Button variant="link" class="editor-more" ariaExpanded={advanced} onclick={() => (advanced = !advanced)}>
		{m.m_freevpn_mask_awg3()}
		{#if advanced}<ChevronUp size={16} aria-hidden="true" />{:else}<ChevronDown size={16} aria-hidden="true" />{/if}
	</Button>
	{#if advanced}
		<FormToggle checked={draft.timingJitter} label="TimingJitter" disabled={saving} onchange={(v) => (draft = { ...draft, timingJitter: v })} />
		<AscField
			id="mask-padding"
			name="contentPaddingAddition"
			label="ContentPaddingAddition"
			placeholder={m.asc_bytes_placeholder()}
			value={draft.contentPadding}
			oninput={(v) => (draft = { ...draft, contentPadding: v })}
		/>
		<FormToggle checked={draft.randomTrailers} label="RandomTrailers" hint={m.m_freevpn_mask_trailers_hint()} disabled={saving} onchange={(v) => (draft = { ...draft, randomTrailers: v })} />
		<FormToggle checked={draft.disableCookies} label="DisableCookies" hint={m.asc_note_disable_cookies()} disabled={saving} onchange={(v) => (draft = { ...draft, disableCookies: v })} />
	{/if}
	{#if error}<StateNotice tone="error" alert>{apiErrorMessage(error)}</StateNotice>{/if}
</DraftDrawer>

<style>
	.links {
		margin-top: 0;
	}
	.sizes {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 10px;
	}
</style>
