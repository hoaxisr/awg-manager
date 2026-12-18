<script lang="ts">
	import { ChevronDown, ChevronUp } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Dropdown, Input, RadioGroup, Toggle } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import type { WarpProfile, WarpProtocol, WarpTargetMode, WarpTunnelRef } from '$lib/types/warpscout';
	import ChipCodesEditor from './ChipCodesEditor.svelte';
	import {
		LIMITS,
		QUICK_COLOS,
		fieldFromNumber,
		modeLabel,
		numberFromField,
		profileTargetDescription,
		profileTargetSelectable,
		targetKey,
	} from './warpscoutUi';

	interface Props {
		profile: WarpProfile;
		targets: WarpTunnelRef[];
		idPrefix: string;
		/** Ошибка у поля туннеля (например, не выбран при сохранении). */
		targetError?: string;
	}

	let { profile = $bindable(), targets, idPrefix, targetError }: Props = $props();

	const MODE_ORDER: WarpTargetMode[] = ['kernel', 'native', 'system'];
	const proton = $derived(profile.provider === 'proton');

	// Редкие фильтры — под «Показать дополнительные настройки», как в диалогах роутера.
	let showMore = $state(false);

	const protocolOptions = $derived<{ value: WarpProtocol; label: string }[]>([
		{ value: 'awg', label: m.warpscout_proto_awg_full() },
		{ value: 'wg', label: 'WireGuard' },
	]);

	const targetOptions = $derived.by((): DropdownOption[] => {
		const sorted = [...targets].sort(
			(a, b) => MODE_ORDER.indexOf(a.mode) - MODE_ORDER.indexOf(b.mode) || a.name.localeCompare(b.name),
		);
		const opts: DropdownOption[] = sorted.map((t) => ({
			value: targetKey(t.mode, t.id),
			label: `${t.name}${t.iface && t.iface !== t.name ? ` (${t.iface})` : ''}`,
			description: profileTargetDescription(t),
			disabled: !profileTargetSelectable(t),
			group: modeLabel(t.mode),
		}));
		if (profile.targetId && !targets.some((t) => t.mode === profile.targetMode && t.id === profile.targetId)) {
			opts.unshift({
				value: targetKey(profile.targetMode, profile.targetId),
				label: m.warpscout_target_missing_opt({ id: profile.targetId }),
				description: m.warpscout_target_missing_desc(),
				group: modeLabel(profile.targetMode),
			});
		}
		return opts;
	});

	function setTarget(key: string): void {
		const ix = key.indexOf(':');
		if (ix <= 0) return;
		profile.targetMode = key.slice(0, ix) as WarpTargetMode;
		profile.targetId = key.slice(ix + 1);
		// Тип профиля — по туннелю: у ProtonVPN автопилот меняет сервер, а не узел WARP.
		const t = targets.find((x) => x.mode === profile.targetMode && x.id === profile.targetId);
		if (t?.isProton) profile.provider = 'proton';
		else delete profile.provider;
	}

	function setAdaptive(v: boolean): void {
		profile.filters.adaptive = v;
		if (v && !profile.filters.searchSeconds) profile.filters.searchSeconds = LIMITS.searchSeconds.def;
	}
</script>

<Input
	label={m.warpscout_profile_name()}
	id={`${idPrefix}-name`}
	placeholder={m.warpscout_profile_name_ph()}
	maxlength={64}
	fullWidth
	bind:value={profile.name}
/>
<div class="field-stack">
	<Dropdown
		label={m.warpscout_target_tunnel()}
		value={profile.targetId ? targetKey(profile.targetMode, profile.targetId) : ''}
		options={targetOptions}
		placeholder={m.warpscout_target_tunnel_ph()}
		fullWidth
		onchange={setTarget}
	/>
	{#if targetError}
		<p class="field-hint is-error" role="alert">{targetError}</p>
	{/if}
</div>

<h4 class="editor-group-title">{m.freevpn_profile_group_check()}</h4>
<Input
	label={m.warpscout_interval_sec()}
	id={`${idPrefix}-interval`}
	type="number"
	min={String(LIMITS.checkIntervalSec.min)}
	max={String(LIMITS.checkIntervalSec.max)}
	fullWidth
	value={fieldFromNumber(profile.checkIntervalSec)}
	oninput={(v) => (profile.checkIntervalSec = numberFromField(v))}
/>
<Input
	label={m.warpscout_fail_threshold()}
	id={`${idPrefix}-fails`}
	type="number"
	min={String(LIMITS.failThreshold.min)}
	max={String(LIMITS.failThreshold.max)}
	fullWidth
	value={fieldFromNumber(profile.failThreshold)}
	oninput={(v) => (profile.failThreshold = numberFromField(v))}
/>
<Input
	label={m.warpscout_cooldown_sec()}
	help={m.warpscout_cooldown_tip()}
	id={`${idPrefix}-cooldown`}
	type="number"
	min={String(LIMITS.cooldownSec.min)}
	max={String(LIMITS.cooldownSec.max)}
	fullWidth
	value={fieldFromNumber(profile.cooldownSec)}
	oninput={(v) => (profile.cooldownSec = numberFromField(v))}
/>

<h4 class="editor-group-title">{m.freevpn_profile_group_pick()}</h4>
{#if !proton}
	<RadioGroup
		label={m.warpscout_proto_label()}
		name={`${idPrefix}-protocol`}
		value={profile.filters.protocol}
		options={protocolOptions}
		onchange={(v) => (profile.filters.protocol = v)}
	/>
{/if}
<Input
	label={m.warpscout_max_rtt()}
	help={m.warpscout_max_rtt_hint()}
	id={`${idPrefix}-rtt`}
	type="number"
	min={String(LIMITS.maxRttMs.min)}
	max={String(LIMITS.maxRttMs.max)}
	placeholder="0"
	fullWidth
	value={fieldFromNumber(profile.filters.maxRttMs)}
	oninput={(v) => (profile.filters.maxRttMs = numberFromField(v))}
/>
<ChipCodesEditor
	label={m.warpscout_allowed_countries()}
	values={profile.filters.allowedCountries ?? []}
	codeLength={2}
	placeholder="FI, DE…"
	emptyLabel={m.warpscout_empty_any()}
	showFlags
	ariaLabel={m.warpscout_allowed_countries_aria()}
	onchange={(next) => (profile.filters.allowedCountries = next)}
/>
{#if !proton}
	{#if profile.filters.protocol === 'awg'}
		<Toggle
			checked={Boolean(profile.filters.adaptive)}
			size="sm"
			spinner="none"
			label={m.warpscout_adaptive_label()}
			onchange={setAdaptive}
		/>
		{#if profile.filters.adaptive}
			<Input
				label={m.warpscout_search_seconds()}
				help={m.warpscout_search_seconds_hint()}
				id={`${idPrefix}-search-sec`}
				type="number"
				min={String(LIMITS.searchSeconds.min)}
				max={String(LIMITS.searchSeconds.max)}
				placeholder={String(LIMITS.searchSeconds.def)}
				fullWidth
				value={fieldFromNumber(profile.filters.searchSeconds)}
				oninput={(v) => (profile.filters.searchSeconds = numberFromField(v))}
			/>
		{/if}
	{/if}
	<button
		type="button"
		class="kv-link editor-more"
		aria-expanded={showMore}
		onclick={() => (showMore = !showMore)}
	>
		{showMore ? m.freevpn_editor_less() : m.freevpn_editor_more()}
		{#if showMore}<ChevronUp size={16} aria-hidden="true" />{:else}<ChevronDown size={16} aria-hidden="true" />{/if}
	</button>
	{#if showMore}
		<ChipCodesEditor
			label={m.warpscout_exclude_colos()}
			values={profile.filters.excludeColos ?? []}
			codeLength={3}
			quick={QUICK_COLOS}
			placeholder={m.warpscout_iata_placeholder()}
			emptyLabel={m.warpscout_empty_none()}
			ariaLabel={m.warpscout_exclude_colos_aria()}
			onchange={(next) => (profile.filters.excludeColos = next)}
		/>
		<Toggle
			checked={profile.filters.requireTelegram}
			size="sm"
			spinner="none"
			label={m.warpscout_require_tg()}
			onchange={(v) => (profile.filters.requireTelegram = v)}
		/>
	{/if}
{/if}

<style>
	.field-stack {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}
	.field-stack .field-hint {
		margin: 0;
	}
</style>
