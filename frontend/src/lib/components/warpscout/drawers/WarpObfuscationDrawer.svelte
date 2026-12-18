<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { signatureHostPresetOptions } from '$lib/utils/protocols';
	import { Button, Dropdown, Tabs } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import type { Tab } from '$lib/components/ui/tabs-model';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpAWGParams, WarpSignatureHostPreset } from '$lib/types/warpscout';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpFindJunkPanel from '../WarpFindJunkPanel.svelte';
	import {
		LIMITS,
		SIGNATURE_PROFILES,
		awg3SummaryTag,
		isValidContentPadding,
		isValidDomainListInput,
		sanitizeConfig,
		sectionEqual,
	} from '../warpscoutUi';
	import WarpDrawerShell from './WarpDrawerShell.svelte';

	type TabId = 'params' | 'findjunk';

	interface Props {
		st: FreeVpnState;
		initialTab: TabId;
		onclose: () => void;
	}

	let { st, initialTab, onclose }: Props = $props();

	// Окно монтируется при открытии: черновик — копия сохранённого на этот момент.
	// Обновления конфигурации под открытым окном поля не трогают; исключение —
	// применённая попытка подбора, это и есть сохранение (см. takeSaved).
	let awg = $state<WarpAWGParams>(untrack(() => ({ ...st.ws!.config.awg })));
	// Снимок, с которым сравнивается черновик: сохранение awg извне (другая
	// вкладка) не делает окно без правок «грязным».
	let initialAwg = $state<WarpAWGParams>(untrack(() => ({ ...st.ws!.config.awg })));
	let tab = $state<TabId>(untrack(() => initialTab));
	let cpFieldOpen = $state(untrack(() => Boolean(st.ws!.config.awg.contentPadding)));

	const ws = $derived(st.ws);
	const config = $derived(st.ws!.config);
	const findJunk = $derived(ws?.findJunk ?? null);
	const obfuscationSources = $derived(ws?.obfuscationSources ?? []);
	const supportsAsc3 = $derived(ws?.supportsAsc3 ?? false);
	const supportsKernelAwg31 = $derived(ws?.supportsKernelAwg31 ?? false);
	const dirty = $derived(!sectionEqual({ ...config, awg }, { ...config, awg: initialAwg }, 'awg'));

	const tabs = $derived<Tab[]>([
		{ id: 'params', label: m.warpscout_awg_tab_params() },
		{ id: 'findjunk', label: m.warpscout_awg_tab_findjunk() },
	]);

	const junkRunning = $derived(findJunk?.running ?? false);
	// Не $state: хранит предыдущее значение для детекции фронта false -> true без повторного запуска $effect.
	let prevJunkRunning = untrack(() => junkRunning);
	$effect(() => {
		if (junkRunning && !prevJunkRunning) tab = 'findjunk';
		prevJunkRunning = junkRunning;
	});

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

<WarpDrawerShell
	title={m.warpscout_awg_pop_title()}
	description={m.freevpn_drawer_desc_obf()}
	{dirty}
	locked={st.saving}
	{onclose}
>
	<div class="awg-drawer-content">
		<Tabs {tabs} active={tab} onchange={(id) => (tab = id as TabId)} />

		<div class="awg-pop-body" class:tab-hidden={tab !== 'params'}>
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
				<div class="sig-domain-box">
					<Dropdown
						label={m.warpscout_awg_domain_label()}
						help={awg.signatureHostPreset === 'custom' ? m.warpscout_awg_domain_custom_hint() : undefined}
						value={awg.signatureHostPreset ?? 'default'}
						options={domainPresetOptions}
						fullWidth
						onchange={changeSignatureHostPreset}
					/>
					{#if awg.signatureHostPreset === 'custom'}
						<input
							class="field-input mono"
							class:input-invalid={!customDomainValid}
							type="text"
							placeholder={m.warpscout_awg_domain_custom_placeholder()}
							spellcheck="false"
							autocomplete="off"
							value={awg.signatureDomain ?? ''}
							oninput={(e) => onSignatureDomainInput((e.currentTarget as HTMLInputElement).value)}
						/>
						{#if !customDomainValid}
							<p class="fj-err">{m.warpscout_awg_domain_invalid()}</p>
						{/if}
					{/if}
					{#if awg.generatedDomain}
						<p class="pop-hint mono">{m.warpscout_awg_domain_generated({ domain: awg.generatedDomain })}</p>
					{/if}
				</div>
			{/if}

			<div class="awg-nums">
				<label class="num-field">
					<span>Jc</span>
					<input class="field-input mono" type="number" min={LIMITS.jc.min} max={LIMITS.jc.max} bind:value={awg.jc} />
				</label>
				<label class="num-field">
					<span>Jmin</span>
					<input class="field-input mono" type="number" min={LIMITS.jmin.min} max={LIMITS.jmin.max} bind:value={awg.jmin} />
				</label>
				<label class="num-field">
					<span>Jmax</span>
					<input class="field-input mono" type="number" min={LIMITS.jmax.min} max={LIMITS.jmax.max} bind:value={awg.jmax} />
				</label>
			</div>

			<div class="awg3-box">
				<div class="awg3-title">{m.warpscout_awg3_section()}</div>
				<label class="awg3-check">
					<input
						type="checkbox"
						checked={!!awg.timingJitter}
						onchange={(e) => setTimingJitter((e.currentTarget as HTMLInputElement).checked)}
					/>
					<span>{m.warpscout_awg3_jitter_label()}</span>
				</label>
				<div class="awg3-pad-row">
					<label class="awg3-check">
						<input
							type="checkbox"
							checked={cpFieldOpen || !!(awg.contentPadding ?? '').trim()}
							onchange={(e) => toggleContentPadding((e.currentTarget as HTMLInputElement).checked)}
						/>
						<span>{m.warpscout_awg3_padding_label()}</span>
					</label>
					{#if cpFieldOpen || !!(awg.contentPadding ?? '').trim()}
						<input
							class="field-input awg3-pad-input mono"
							class:input-invalid={!cpValid}
							type="text"
							maxlength={11}
							placeholder={m.warpscout_awg3_padding_placeholder()}
							spellcheck="false"
							autocomplete="off"
							value={awg.contentPadding ?? ''}
							oninput={(e) => onContentPaddingInput((e.currentTarget as HTMLInputElement).value)}
						/>
					{/if}
				</div>
				{#if !cpValid}
					<p class="fj-err">{m.warpscout_awg3_padding_invalid()}</p>
				{/if}
				{#if !supportsAsc3 && (awg.timingJitter || !!(awg.contentPadding ?? '').trim())}
					<p class="pop-hint">{m.warpscout_awg3_fw_hint()}</p>
				{/if}
			</div>

			<div class="awg3-box">
				<div class="awg3-title">{m.warpscout_awg31_section()}</div>
				<label class="awg3-check">
					<input
						type="checkbox"
						checked={!!awg.disableCookies}
						onchange={(e) => setDisableCookies((e.currentTarget as HTMLInputElement).checked)}
					/>
					<span>{m.warpscout_awg31_cookies_label()}</span>
				</label>
				<label class="awg3-check">
					<input
						type="checkbox"
						checked={!!awg.randomTrailers}
						onchange={(e) => setRandomTrailers((e.currentTarget as HTMLInputElement).checked)}
					/>
					<span>{m.warpscout_awg31_trailers_label()}</span>
				</label>
				{#if awg.randomTrailers}
					<p class="fj-warn">{m.warpscout_awg31_warp_warn()}</p>
				{/if}
				{#if (awg.randomTrailers || awg.disableCookies) && (!supportsAsc3 || !supportsKernelAwg31)}
					<p class="pop-hint">
						{#if !supportsAsc3 && !supportsKernelAwg31}
							{m.warpscout_awg31_compat_none()}
						{:else if supportsKernelAwg31}
							{m.warpscout_awg31_compat_kernel_only()}
						{:else}
							{m.warpscout_awg31_compat_native_only()}
						{/if}
					</p>
				{/if}
			</div>
		</div>

		<div class:tab-hidden={tab !== 'findjunk'}>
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
				onfindjunkapplied={onApplied}
				onfindjunkchanged={() => st.reload()}
			/>
		</div>
	</div>
	{#snippet actions(cancel)}
		<Button variant="ghost" disabled={st.saving} onclick={cancel}>{m.common_cancel()}</Button>
		<Button
			variant="primary"
			loading={st.saving}
			disabled={!dirty || !cpValid || !customDomainValid}
			onclick={save}
		>
			{m.common_save()}
		</Button>
	{/snippet}
</WarpDrawerShell>

<style>
	.awg-drawer-content {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		min-width: 0;
		max-width: 100%;
		overflow-x: hidden;
	}
	.tab-hidden {
		display: none !important;
	}
	.awg-pop-body {
		display: flex;
		flex-direction: column;
		gap: 0.55rem;
	}
	.awg-nums {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 0.45rem;
	}
	.num-field {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		font-size: 0.78rem;
		font-weight: 500;
		color: var(--color-text-secondary);
	}
	.sig-domain-box,
	.awg3-box {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
		padding: 0.65rem 0 0;
		border-radius: 0;
		border: 0;
		border-top: 1px solid var(--color-border);
		background: transparent;
	}
	.awg3-title {
		font-size: 0.78rem;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.awg3-check {
		display: inline-flex;
		align-items: center;
		gap: 0.45rem;
		font-size: 0.8rem;
		color: var(--color-text-primary);
		cursor: pointer;
	}
	.awg3-pad-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		flex-wrap: wrap;
	}
	.awg3-pad-input {
		width: 7rem;
	}
	.input-invalid {
		border-color: var(--color-error);
	}
	.fj-warn {
		margin: 0;
		font-size: 0.76rem;
		line-height: 1.35;
		color: var(--color-warning);
	}
	.fj-err {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-error);
	}
	.mono {
		font-family: var(--font-mono);
	}

</style>
