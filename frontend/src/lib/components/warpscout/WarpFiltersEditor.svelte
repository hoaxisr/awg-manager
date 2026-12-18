<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { Input, RadioGroup, Toggle } from '$lib/components/ui';
	import type { WarpFilters, WarpProtocol } from '$lib/types/warpscout';
	import ChipCodesEditor from './ChipCodesEditor.svelte';
	import { LIMITS, QUICK_COLOS, fieldFromNumber, numberFromField } from './warpscoutUi';

	interface Props {
		filters: WarpFilters;
		disabled?: boolean;
		hideProtocol?: boolean;
		idPrefix: string;
		actions?: Snippet;
	}

	let {
		filters = $bindable(),
		disabled = false,
		hideProtocol = false,
		idPrefix,
		actions,
	}: Props = $props();

	const protocolOptions = $derived<{ value: WarpProtocol; label: string }[]>([
		{ value: 'awg', label: m.warpscout_proto_awg_full() },
		{ value: 'wg', label: 'WireGuard' },
	]);
</script>

<div class="filters-root">
	<div class="filters-grid" class:no-proto={hideProtocol}>
		{#if !hideProtocol}
			<div class="field field-proto">
				<RadioGroup
					label={m.warpscout_proto_label()}
					name={`${idPrefix}-protocol`}
					value={filters.protocol}
					options={protocolOptions}
					{disabled}
					onchange={(v) => (filters.protocol = v)}
				/>
			</div>
		{/if}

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
			<Input
				label={m.warpscout_max_rtt()}
				help={m.warpscout_max_rtt_hint()}
				id={`${idPrefix}-rtt`}
				type="number"
				min={String(LIMITS.maxRttMs.min)}
				max={String(LIMITS.maxRttMs.max)}
				step="10"
				placeholder="0"
				fullWidth
				value={fieldFromNumber(filters.maxRttMs)}
				oninput={(v) => (filters.maxRttMs = numberFromField(v))}
				{disabled}
			/>
		</div>
	</div>

	<div class="filters-bar">
		<div class="bar-toggles">
			<Toggle
				checked={filters.requireTelegram}
				size="sm"
				spinner="none"
				label={m.warpscout_require_tg()}
				{disabled}
				onchange={(v) => (filters.requireTelegram = v)}
			/>
			{#if filters.protocol === 'awg'}
				<Toggle
					checked={Boolean(filters.adaptive)}
					size="sm"
					spinner="none"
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
					<span class="budget-field">
						<Input
							label={m.warpscout_search_seconds()}
							help={m.warpscout_search_seconds_hint()}
							id={`${idPrefix}-search-sec`}
							type="number"
							min={String(LIMITS.searchSeconds.min)}
							max={String(LIMITS.searchSeconds.max)}
							step="1"
							placeholder={String(LIMITS.searchSeconds.def)}
							fullWidth
							value={fieldFromNumber(filters.searchSeconds)}
							oninput={(v) => (filters.searchSeconds = numberFromField(v))}
							{disabled}
						/>
					</span>
				{/if}
			{/if}
			</div>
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
		/* Рамки полей — по нижнему краю: над рамкой «Исключить дата-центры» ещё ряд быстрых кодов. */
		align-items: end;
	}
	.field-rtt {
		padding-top: 6px;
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
	/* Бюджет поиска — узкое поле в строке переключателей; место сверху — под подпись на рамке. */
	.budget-field {
		width: 9.5rem;
		padding-top: 6px;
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
		.bar-actions {
			width: 100%;
			justify-content: space-between;
			margin-left: 0;
		}
	}
</style>
