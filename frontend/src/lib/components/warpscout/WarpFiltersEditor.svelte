<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { Dropdown, SegmentedControl, Toggle } from '$lib/components/ui';
	import type { DropdownOption, SegmentedOption } from '$lib/components/ui';
	import type {
		WarpFilters,
		WarpMasqueTransport,
		WarpProtocol,
		WarpSignatureHostPreset,
		WarpTargetMode,
	} from '$lib/types/warpscout';
	import ChipCodesEditor from './ChipCodesEditor.svelte';
	import { LIMITS, QUICK_COLOS } from './warpscoutUi';

	interface Props {
		filters: WarpFilters;
		disabled?: boolean;
		hideProtocol?: boolean;
		/** Профиль ProtonVPN: колокейшны, протокол и Telegram к нему не относятся. */
		proton?: boolean;
		targetMode?: WarpTargetMode;
		idPrefix: string;
		actions?: Snippet;
	}

	let {
		filters = $bindable(),
		disabled = false,
		hideProtocol = false,
		proton = false,
		targetMode,
		idPrefix,
		actions,
	}: Props = $props();

	const protocolOptions = $derived.by<SegmentedOption<WarpProtocol>[]>(() => {
		if (targetMode === 'masque') {
			return [{ value: 'masque', label: m.warpscout_proto_masque() }];
		}
		if (targetMode) {
			return [
				{ value: 'awg', label: m.warpscout_proto_awg_full() },
				{ value: 'wg', label: 'WireGuard' },
			];
		}
		return [
			{ value: 'awg', label: m.warpscout_proto_awg_full() },
			{ value: 'wg', label: 'WireGuard' },
			{ value: 'masque', label: m.warpscout_proto_masque() },
		];
	});
	const masqueTransportOptions = $derived<SegmentedOption<WarpMasqueTransport>[]>([
		{ value: 'auto', label: m.warpscout_masque_transport_auto() },
		{ value: 'http3', label: 'HTTP/3' },
		{ value: 'http2', label: 'HTTP/2' },
	]);
	const masqueSniPresetOptions = $derived<DropdownOption[]>([
		{ value: 'default', label: m.protocols_host_preset_default() },
		{ value: 'ru_whitelist', label: m.protocols_host_preset_ru_whitelist() },
		{ value: 'cdn', label: m.protocols_host_preset_cdn() },
		{ value: 'custom', label: m.protocols_host_preset_custom() },
	]);
</script>

<div class="filters-root">
	<div class="filters-grid" class:no-proto={hideProtocol || proton}>
		{#if !hideProtocol && !proton}
			<div class="field field-proto">
				<div class="field-head">
					<span class="ws-label">{m.warpscout_proto_label()}</span>
				</div>
				<div class="seg-wrap">
					<SegmentedControl
						value={filters.protocol}
						options={protocolOptions}
						ariaLabel={m.warpscout_proto_label()}
						{disabled}
						onchange={(v) => (filters.protocol = v)}
					/>
				</div>
			</div>
		{/if}

		{#if !proton}
			<div class="field field-iata">
				<ChipCodesEditor
					label={m.warpscout_exclude_colos()}
					values={filters.excludeColos ?? []}
					codeLength={3}
					quick={QUICK_COLOS}
					placeholder={m.warpscout_iata_placeholder()}
					emptyLabel={m.warpscout_empty_none()}
					ariaLabel={m.warpscout_exclude_colos_aria()}
					{disabled}
					onchange={(next) => (filters.excludeColos = next)}
				/>
			</div>
		{/if}

		<div class="field field-iso">
			<ChipCodesEditor
				label={m.warpscout_allowed_countries()}
				values={filters.allowedCountries ?? []}
				codeLength={2}
				placeholder="FI, DE…"
				emptyLabel={m.warpscout_empty_any()}
				showFlags
				ariaLabel={m.warpscout_allowed_countries_aria()}
				{disabled}
				onchange={(next) => (filters.allowedCountries = next)}
			/>
		</div>

		<div class="field field-rtt">
			<div class="field-head">
				<label class="ws-label" for={`${idPrefix}-rtt`}>{m.warpscout_max_rtt()}</label>
				<span class="hint" title={m.warpscout_max_rtt_hint()}>0 = ∞</span>
			</div>
			<input
				id={`${idPrefix}-rtt`}
				class="field-input mono"
				type="number"
				min={LIMITS.maxRttMs.min}
				max={LIMITS.maxRttMs.max}
				step="10"
				placeholder="0"
				title={m.warpscout_max_rtt_hint()}
				bind:value={filters.maxRttMs}
				{disabled}
			/>
		</div>
	</div>

	{#if filters.protocol === 'masque'}
		<div class="masque-row">
			<div class="field">
				<div class="field-head">
					<span class="ws-label">{m.warpscout_masque_transport_label()}</span>
				</div>
				<div class="seg-wrap">
					<SegmentedControl
						value={filters.masqueTransport ?? 'auto'}
						options={masqueTransportOptions}
						ariaLabel={m.warpscout_masque_transport_label()}
						{disabled}
						onchange={(v) => (filters.masqueTransport = v === 'auto' ? undefined : v)}
					/>
				</div>
			</div>
			<div class="field">
				<div class="field-head">
					<span class="ws-label">{m.warpscout_masque_sni_preset_label()}</span>
				</div>
				<Dropdown
					value={filters.masqueSniPreset ?? 'default'}
					options={masqueSniPresetOptions}
					fullWidth
					{disabled}
					onchange={(v) => {
						const p = v as WarpSignatureHostPreset;
						filters.masqueSniPreset = p === 'default' ? undefined : p;
						if (p !== 'custom') filters.masqueSni = undefined;
					}}
				/>
			</div>
			{#if filters.masqueSniPreset === 'custom'}
				<div class="field field-sni-custom">
					<div class="field-head">
						<label class="ws-label" for={`${idPrefix}-masque-sni`}>{m.protocols_host_preset_custom()}</label>
					</div>
					<input
						id={`${idPrefix}-masque-sni`}
						class="field-input mono"
						type="text"
						placeholder={m.warpscout_masque_sni_custom_ph()}
						bind:value={filters.masqueSni}
						{disabled}
					/>
				</div>
			{/if}
		</div>
	{/if}

	<div class="filters-bar">
		{#if !proton}
			<div class="bar-toggles">
				<Toggle
					checked={filters.requireTelegram}
					size="sm"
					label={m.warpscout_require_tg()}
					{disabled}
					onchange={(v) => (filters.requireTelegram = v)}
				/>
				{#if filters.protocol === 'awg'}
					<Toggle
						checked={Boolean(filters.adaptive)}
						size="sm"
						label={m.warpscout_adaptive_label()}
						{disabled}
						onchange={(v) => {
							filters.adaptive = v;
							if (v && !filters.searchSeconds) {
								filters.searchSeconds = LIMITS.searchSeconds.def;
							}
						}}
					/>
					{#if filters.adaptive}
						<label
							class="budget-field"
							for={`${idPrefix}-search-sec`}
							title={m.warpscout_search_seconds_hint()}
						>
							<span class="ws-label">{m.warpscout_search_seconds()}</span>
							<input
								id={`${idPrefix}-search-sec`}
								class="field-input compact mono budget-input"
								type="number"
								min={LIMITS.searchSeconds.min}
								max={LIMITS.searchSeconds.max}
								step="1"
								placeholder={String(LIMITS.searchSeconds.def)}
								bind:value={filters.searchSeconds}
								{disabled}
							/>
						</label>
					{/if}
				{/if}
			</div>
		{/if}
		{#if actions}
			<div class="bar-actions">
				{@render actions()}
			</div>
		{/if}
	</div>
</div>

<style>
	.filters-root {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}
	.filters-grid {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
		gap: 0.5rem 0.65rem;
		align-items: start;
	}
	.filters-grid:not(.no-proto) .field-proto {
		order: 1;
	}
	.filters-grid:not(.no-proto) .field-rtt {
		order: 2;
	}
	.filters-grid:not(.no-proto) .field-iata {
		order: 3;
		grid-column: 1 / -1;
	}
	.filters-grid:not(.no-proto) .field-iso {
		order: 4;
		grid-column: 1 / -1;
	}
	.filters-grid.no-proto {
		grid-template-columns: minmax(11rem, 1.45fr) minmax(7.5rem, 0.95fr) 7.6rem;
	}
	.field {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		min-width: 0;
	}
	.field-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.25rem;
		flex-wrap: nowrap;
		min-height: 1.125rem;
	}
	.seg-wrap {
		align-self: flex-start;
		max-width: 100%;
	}
	.ws-label {
		font-size: 0.73rem;
		font-weight: 500;
		color: var(--color-text-secondary);
		line-height: 1.2;
		white-space: nowrap;
	}
	.hint {
		font-size: 0.68rem;
		color: var(--color-text-muted);
		font-family: var(--font-mono);
		line-height: 1.2;
		white-space: nowrap;
		flex-shrink: 0;
	}
	.mono {
		font-family: var(--font-mono);
	}
	.masque-row {
		display: grid;
		grid-template-columns: auto minmax(10rem, 1fr);
		gap: 0.5rem 0.65rem;
		align-items: start;
	}
	.masque-row .field-sni-custom {
		grid-column: 1 / -1;
	}
	@media (max-width: 640px) {
		.masque-row {
			grid-template-columns: 1fr;
		}
	}
	.filters-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
		flex-wrap: wrap;
	}
	.bar-toggles {
		display: flex;
		align-items: center;
		gap: 0.45rem 0.9rem;
		flex-wrap: wrap;
	}
	.budget-field {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		white-space: nowrap;
	}
	.budget-input {
		width: 4.1rem;
		text-align: center;
	}
	.bar-actions {
		display: flex;
		align-items: center;
		gap: 0.55rem;
		margin-left: auto;
		flex-wrap: wrap;
	}

	@media (max-width: 820px) {
		.filters-grid.no-proto {
			grid-template-columns: minmax(0, 1fr) 8rem;
		}
		.filters-grid.no-proto .field-iata {
			grid-column: 1 / -1;
		}
	}

	@media (max-width: 640px) {
		.filters-grid,
		.filters-grid.no-proto {
			grid-template-columns: 1fr;
			gap: 0.5rem;
		}
		.filters-grid:not(.no-proto) .field-proto,
		.filters-grid:not(.no-proto) .field-iata,
		.filters-grid:not(.no-proto) .field-iso,
		.filters-grid:not(.no-proto) .field-rtt,
		.filters-grid.no-proto .field-iata {
			order: unset;
			grid-column: auto;
		}
		.seg-wrap {
			align-self: stretch;
			width: 100%;
		}
		.bar-actions {
			width: 100%;
			justify-content: space-between;
			margin-left: 0;
		}
	}
</style>
