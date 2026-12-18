<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { signatureHostPresetOptions } from '$lib/utils/protocols';
	import { Button, Dropdown, Input, Toggle } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpAWGParams, WarpSignatureHostPreset } from '$lib/types/warpscout';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpFindJunkPanel from '../WarpFindJunkPanel.svelte';
	import {
		LIMITS,
		SIGNATURE_PROFILES,
		awg3SummaryTag,
		fieldFromNumber,
		isValidContentPadding,
		isValidDomainListInput,
		numberFromField,
		sanitizeConfig,
		sectionEqual,
	} from '../warpscoutUi';
	import WarpEditorShell from './WarpEditorShell.svelte';

	interface Props {
		st: FreeVpnState;
		onclose: () => void;
	}

	let { st, onclose }: Props = $props();

	// Окно монтируется при открытии: черновик — копия сохранённого на этот момент.
	// Обновления конфигурации под открытым окном поля не трогают; исключение —
	// применённая попытка подбора, это и есть сохранение (см. takeSaved).
	let awg = $state<WarpAWGParams>(untrack(() => ({ ...st.ws!.config.awg })));
	// Снимок, с которым сравнивается черновик: сохранение awg извне (другая
	// вкладка) не делает окно без правок «грязным».
	let initialAwg = $state<WarpAWGParams>(untrack(() => ({ ...st.ws!.config.awg })));
	let cpFieldOpen = $state(untrack(() => Boolean(st.ws!.config.awg.contentPadding)));

	const ws = $derived(st.ws);
	const config = $derived(st.ws!.config);
	const findJunk = $derived(ws?.findJunk ?? null);
	const obfuscationSources = $derived(ws?.obfuscationSources ?? []);
	const supportsAsc3 = $derived(ws?.supportsAsc3 ?? false);
	const supportsKernelAwg31 = $derived(ws?.supportsKernelAwg31 ?? false);
	const dirty = $derived(!sectionEqual({ ...config, awg }, { ...config, awg: initialAwg }, 'awg'));

	// Номер применённой попытки; его смена — подбор записал параметры в конфигурацию.
	const appliedKey = $derived(findJunk?.applied ? findJunk.appliedAttempt || findJunk.best?.attempt || 0 : 0);
	// Не $state: предыдущий номер для сравнения без повторного запуска $effect.
	let prevAppliedKey = untrack(() => appliedKey);
	$effect(() => {
		const key = appliedKey;
		if (key === prevAppliedKey) return;
		prevAppliedKey = key;
		if (key > 0) takeSaved();
	});

	// Единственное исключение из «обновления не трогают поля»: применение попытки
	// подбора сохраняет её на сервере, поэтому окно показывает сохранённое.
	function takeSaved(): void {
		const saved = untrack(() => st.ws?.config.awg);
		if (!saved) return;
		awg = { ...saved };
		initialAwg = { ...saved };
		cpFieldOpen = Boolean(saved.contentPadding);
	}

	// Сервер уже записал попытку в конфигурацию: принять её сразу (перечитывание
	// может не пройти) и перечитать состояние.
	async function onApplied(next: WarpAWGParams): Promise<void> {
		notifications.success(m.warpscout_findjunk_applied_ok());
		if (st.ws) st.ws.config = { ...st.ws.config, awg: { ...next } };
		await st.reload();
		takeSaved();
	}

	async function save(): Promise<void> {
		if (!dirty || !cpValid || !customDomainValid) return;
		if (await st.saveConfig({ awg: sanitizeConfig({ ...config, awg }).awg })) {
			notifications.success(m.warpscout_awg_saved());
			onclose();
		}
	}

	const cpValid = $derived(isValidContentPadding(awg.contentPadding));
	const cpOn = $derived(cpFieldOpen || !!(awg.contentPadding ?? '').trim());
	// Где опции AWG 3.1 не применятся — пояснение за «?» у переключателей.
	const awg31Compat = $derived(
		supportsAsc3 && supportsKernelAwg31
			? undefined
			: !supportsAsc3 && !supportsKernelAwg31
				? m.warpscout_awg31_compat_none()
				: supportsKernelAwg31
					? m.warpscout_awg31_compat_kernel_only()
					: m.warpscout_awg31_compat_native_only(),
	);
	const customDomainValid = $derived(
		awg.signatureProfile === 'custom' ||
			awg.signatureProfile === 'none' ||
			awg.signatureHostPreset !== 'custom' ||
			isValidDomainListInput(awg.signatureDomain),
	);
	const showDomainPool = $derived(awg.signatureProfile !== 'custom' && awg.signatureProfile !== 'none');

	const domainPresetOptions = $derived<DropdownOption[]>(
		signatureHostPresetOptions().map((o) => ({
			value: o.value,
			label: o.label,
			description: o.description,
		})),
	);

	const signatureOptions = $derived.by<DropdownOption[]>(() => {
		const opts: DropdownOption[] = SIGNATURE_PROFILES.map((s) => ({
			value: s,
			label: s === 'none' ? m.warpscout_sig_none() : s,
		}));
		if (awg.signatureProfile === 'custom') {
			opts.unshift({ value: 'custom', label: m.warpscout_sig_custom() });
		}
		return opts;
	});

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

	// Список — действие «скопировать», а не выбор: после копирования он
	// возвращается к заглушке, иначе тот же туннель нельзя выбрать повторно
	// (Dropdown зовёт onchange только при смене значения).
	let copySource = $state('');

	function applyObfSource(key: string): void {
		if (!key) return;
		const src = obfuscationSources.find((s) => `${s.mode}:${s.id}` === key);
		if (src) {
			awg = { ...src.awg };
			cpFieldOpen = Boolean(src.awg.contentPadding);
		}
		copySource = '';
	}

	function changeSignatureProfile(v: string): void {
		const next = { ...awg, signatureProfile: v };
		if (v !== 'custom') {
			// Ключи убираются, а не обнуляются: сервер пустые I1..I5 не
			// присылает, и с пустыми строками черновик не сравнялся бы с
			// сохранённой конфигурацией («не сохранено» без изменений).
			delete next.i1;
			delete next.i2;
			delete next.i3;
			delete next.i4;
			delete next.i5;
		}
		if (v === 'custom' || v === 'none') {
			delete next.signatureHostPreset;
			delete next.signatureDomain;
		}
		awg = next;
	}

	function changeSignatureHostPreset(v: string): void {
		const preset = v as WarpSignatureHostPreset;
		const next = { ...awg };
		if (preset === 'default') {
			delete next.signatureHostPreset;
			delete next.signatureDomain;
		} else {
			next.signatureHostPreset = preset;
			if (preset !== 'custom') delete next.signatureDomain;
		}
		awg = next;
	}

	function onSignatureDomainInput(val: string): void {
		awg = { ...awg, signatureDomain: val };
	}

	function setTimingJitter(checked: boolean): void {
		const next = { ...awg };
		if (checked) next.timingJitter = true;
		else delete next.timingJitter;
		awg = next;
	}

	function toggleContentPadding(checked: boolean): void {
		cpFieldOpen = checked;
		const next = { ...awg };
		if (checked) next.contentPadding = (next.contentPadding ?? '').trim() || '10-100';
		else delete next.contentPadding;
		awg = next;
	}

	function onContentPaddingInput(val: string): void {
		if (val.trim()) cpFieldOpen = true;
		awg = { ...awg, contentPadding: val };
	}

	function setDisableCookies(checked: boolean): void {
		const next = { ...awg };
		if (checked) next.disableCookies = true;
		else delete next.disableCookies;
		awg = next;
	}

	function setRandomTrailers(checked: boolean): void {
		const next = { ...awg };
		if (checked) next.randomTrailers = true;
		else delete next.randomTrailers;
		awg = next;
	}
</script>

<WarpEditorShell
	title={m.warpscout_awg_pop_title()}
	description={m.freevpn_drawer_desc_obf()}
	{dirty}
	locked={st.saving}
	{onclose}
>
	<h4 class="editor-group-title">{m.warpscout_awg_tab_params()}</h4>
	{#if obfuscationSources.length > 0}
		<Dropdown
			label={m.warpscout_awg_copy_label()}
			bind:value={copySource}
			options={copySourceOptions}
			fullWidth
			onchange={applyObfSource}
		/>
	{/if}

	<Dropdown
		label={m.warpscout_awg_sig_label()}
		help={awg.signatureProfile === 'custom' ? m.warpscout_awg_custom_hint() : m.warpscout_awg_hint()}
		value={awg.signatureProfile}
		options={signatureOptions}
		fullWidth
		onchange={changeSignatureProfile}
	/>

	{#if showDomainPool}
		<Dropdown
			label={m.warpscout_awg_domain_label()}
			help={awg.signatureHostPreset === 'custom' ? m.warpscout_awg_domain_custom_hint() : undefined}
			value={awg.signatureHostPreset ?? 'default'}
			options={domainPresetOptions}
			fullWidth
			onchange={changeSignatureHostPreset}
		/>
		{#if awg.signatureHostPreset === 'custom'}
			<Input
				ariaLabel={m.warpscout_awg_domain_custom_hint()}
				placeholder={m.warpscout_awg_domain_custom_placeholder()}
				spellcheck={false}
				autocomplete="off"
				fullWidth
				value={awg.signatureDomain ?? ''}
				error={customDomainValid ? undefined : m.warpscout_awg_domain_invalid()}
				oninput={onSignatureDomainInput}
			/>
		{/if}
		{#if awg.generatedDomain}
			<p class="pop-hint mono">{m.warpscout_awg_domain_generated({ domain: awg.generatedDomain })}</p>
		{/if}
	{/if}

	<div class="awg-nums">
		<Input
			label="Jc"
			type="number"
			min={String(LIMITS.jc.min)}
			max={String(LIMITS.jc.max)}
			value={fieldFromNumber(awg.jc)}
			oninput={(v) => (awg.jc = numberFromField(v))}
		/>
		<Input
			label="Jmin"
			type="number"
			min={String(LIMITS.jmin.min)}
			max={String(LIMITS.jmin.max)}
			value={fieldFromNumber(awg.jmin)}
			oninput={(v) => (awg.jmin = numberFromField(v))}
		/>
		<Input
			label="Jmax"
			type="number"
			min={String(LIMITS.jmax.min)}
			max={String(LIMITS.jmax.max)}
			value={fieldFromNumber(awg.jmax)}
			oninput={(v) => (awg.jmax = numberFromField(v))}
		/>
	</div>

	<div class="awg3-box">
		<span class="awg3-title">{m.warpscout_awg3_section()}</span>
		<Toggle
			checked={!!awg.timingJitter}
			size="sm"
			spinner="none"
			label={m.warpscout_awg3_jitter_label()}
			help={supportsAsc3 ? undefined : m.warpscout_awg3_fw_hint()}
			onchange={setTimingJitter}
		/>
		<Toggle
			checked={cpOn}
			size="sm"
			spinner="none"
			label={m.warpscout_awg3_padding_label()}
			help={supportsAsc3 ? undefined : m.warpscout_awg3_fw_hint()}
			onchange={toggleContentPadding}
		/>
		{#if cpOn}
			<Input
				maxlength={11}
				placeholder={m.warpscout_awg3_padding_placeholder()}
				spellcheck={false}
				autocomplete="off"
				fullWidth
				value={awg.contentPadding ?? ''}
				error={cpValid ? undefined : m.warpscout_awg3_padding_invalid()}
				oninput={onContentPaddingInput}
			/>
		{/if}
	</div>

	<div class="awg3-box">
		<span class="awg3-title">{m.warpscout_awg31_section()}</span>
		<Toggle
			checked={!!awg.disableCookies}
			size="sm"
			spinner="none"
			label={m.warpscout_awg31_cookies_label()}
			help={awg31Compat}
			onchange={setDisableCookies}
		/>
		<Toggle
			checked={!!awg.randomTrailers}
			size="sm"
			spinner="none"
			label={m.warpscout_awg31_trailers_label()}
			help={awg31Compat}
			onchange={setRandomTrailers}
		/>
		{#if awg.randomTrailers}
			<p class="field-callout-warn">{m.warpscout_awg31_warp_warn()}</p>
		{/if}
	</div>

	{#snippet aside()}
		<WarpFindJunkPanel
			bind:form={st.junkForm}
			{awg}
			{findJunk}
			engineAvailable={ws?.engine.available ?? false}
			hasAccount={!!ws?.account}
			scanRunning={ws?.scan.running ?? false}
			scanInterface={(config.scanInterface ?? '').trim()}
			{cpValid}
			{domainPresetOptions}
			{dirty}
			onfindjunkapplied={onApplied}
			onfindjunkchanged={() => st.reload()}
		/>
	{/snippet}
	{#snippet actions(cancel)}
		<Button
			variant="primary"
			loading={st.saving}
			disabled={!dirty || !cpValid || !customDomainValid}
			onclick={save}
		>
			{m.common_save()}
		</Button>
		<Button variant="ghost" disabled={st.saving} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</WarpEditorShell>

<style>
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
	.mono {
		font-family: var(--font-mono);
	}
</style>
