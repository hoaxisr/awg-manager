<script lang="ts">
	import { m } from '$lib/i18n';
	import { Dropdown, SegmentedControl } from '$lib/components/ui';
	import type { DropdownOption, SegmentedOption } from '$lib/components/ui';
	import type { ProtonSource, WarpProfile, WarpTargetMode, WarpTunnelRef } from '$lib/types/warpscout';
	import WarpFiltersEditor from './WarpFiltersEditor.svelte';
	import { LIMITS, modeLabel, targetKey, targetOptionDescription, targetSelectableFor } from './warpscoutUi';

	interface Props {
		profile: WarpProfile;
		targets: WarpTunnelRef[];
		idPrefix: string;
		hasProtonFree?: boolean;
		protonCustomCount?: number;
	}

	let {
		profile = $bindable(),
		targets,
		idPrefix,
		hasProtonFree = false,
		protonCustomCount = 0,
	}: Props = $props();

	const protonSourceOptions: SegmentedOption<ProtonSource>[] = [
		{ value: 'free', label: 'Бесплатный (Free)' },
		{ value: 'custom', label: 'Мои конфиги' },
	];

	const MODE_ORDER: WarpTargetMode[] = ['kernel', 'native', 'system'];

	const targetOptions = $derived.by((): DropdownOption[] => {
		const sorted = [...targets].sort(
			(a, b) => MODE_ORDER.indexOf(a.mode) - MODE_ORDER.indexOf(b.mode) || a.name.localeCompare(b.name),
		);
		const opts: DropdownOption[] = sorted.map((t) => ({
			value: targetKey(t.mode, t.id),
			label: `${t.name}${t.iface && t.iface !== t.name ? ` (${t.iface})` : ''}`,
			description: targetOptionDescription(t, 'any'),
			disabled: !targetSelectableFor(t, 'any'),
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
		const nextMode = key.slice(0, ix) as WarpTargetMode;
		const nextId = key.slice(ix + 1);
		profile.targetMode = nextMode;
		profile.targetId = nextId;
		const picked = targets.find((t) => t.mode === nextMode && t.id === nextId);
		if (picked?.isProton && !picked.isWarp) {
			profile.provider = 'proton';
			if (!profile.protonSource) {
				profile.protonSource = protonCustomCount > 0 && !hasProtonFree ? 'custom' : 'free';
			}
			profile.filters.excludeColos = [];
		} else {
			delete profile.provider;
			delete profile.protonSource;
			profile.filters.ports = [];
		}
	}
	const selectedTarget = $derived(
		targets.find(
			(t) =>
				targetKey(t.mode, t.id) ===
				(profile.targetId ? targetKey(profile.targetMode, profile.targetId) : ''),
		),
	);
	const isProtonProfile = $derived(
		profile.provider === 'proton' || Boolean(selectedTarget?.isProton && !selectedTarget?.isWarp),
	);
</script>

<div class="editor-drawer">
	<div class="editor-top">
		<label class="field-col">
			<span>{m.warpscout_profile_name()}</span>
			<input
				class="field-input"
				type="text"
				bind:value={profile.name}
				maxlength={64}
				placeholder={m.warpscout_profile_name_ph()}
			/>
		</label>
		<div class="target-col">
			<Dropdown
				label={m.warpscout_target_tunnel()}
				value={profile.targetId ? targetKey(profile.targetMode, profile.targetId) : ''}
				options={targetOptions}
				placeholder={m.warpscout_target_tunnel_ph()}
				fullWidth
				onchange={setTarget}
			/>
		</div>
		<label class="num-field">
			<span>{m.warpscout_interval_sec()}</span>
			<input
				class="field-input mono"
				type="number"
				min={LIMITS.checkIntervalSec.min}
				max={LIMITS.checkIntervalSec.max}
				bind:value={profile.checkIntervalSec}
			/>
		</label>
		<label class="num-field">
			<span>{m.warpscout_fail_threshold()}</span>
			<input
				class="field-input mono"
				type="number"
				min={LIMITS.failThreshold.min}
				max={LIMITS.failThreshold.max}
				bind:value={profile.failThreshold}
			/>
		</label>
		<label class="num-field" title={m.warpscout_cooldown_tip()}>
			<span>{m.warpscout_cooldown_sec()}</span>
			<input
				class="field-input mono"
				type="number"
				min={LIMITS.cooldownSec.min}
				max={LIMITS.cooldownSec.max}
				bind:value={profile.cooldownSec}
			/>
		</label>
	</div>

	{#if isProtonProfile}
		<div class="proton-source-box">
			<div class="proton-source-head">
				<span class="proton-source-label">Источник ProtonVPN</span>
				<SegmentedControl
					value={profile.protonSource || 'free'}
					options={protonSourceOptions}
					ariaLabel="Источник ProtonVPN"
					onchange={(v) => {
						if (selectedTarget?.isProton && !selectedTarget?.isWarp) {
							profile.provider = 'proton';
						}
						profile.protonSource = v;
					}}
				/>
			</div>
			<p class="proton-source-hint">
				{#if (profile.protonSource || 'free') === 'custom'}
					{#if protonCustomCount > 0}
						Загружено личных конфигов: <b>{protonCustomCount}</b>. Автопилот переключает сохранённые .conf (включая ключи и адреса) и резервные порты Proton.
					{:else}
						Личные .conf не добавлены — загрузите их в блоке «ProtonVPN через WARP → Мои конфиги».
					{/if}
				{:else if !hasProtonFree}
					Free-сессия не подключена — подключите её в блоке «ProtonVPN через WARP» или выберите «Мои конфиги».
				{:else}
					Используется автоматическая ротация серверов ProtonVPN Free.
				{/if}
			</p>
		</div>
	{/if}

	<div class="editor-filters">
		<WarpFiltersEditor bind:filters={profile.filters} {idPrefix} />
	</div>
</div>

<style>
	.editor-drawer {
		display: flex;
		flex-direction: column;
		gap: 0.65rem;
		padding: 0.65rem 0.75rem;
		border-top: 1px solid var(--color-border);
		background: color-mix(in srgb, var(--color-bg-secondary) 75%, transparent);
	}
	.editor-top {
		display: grid;
		grid-template-columns: repeat(6, minmax(0, 1fr));
		gap: 0.5rem;
		align-items: end;
	}
	.field-col {
		grid-column: span 3;
	}
	.target-col {
		grid-column: span 3;
	}
	.num-field {
		grid-column: span 2;
	}
	.field-col,
	.num-field {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		font-size: 0.73rem;
		font-weight: 500;
		color: var(--color-text-secondary);
		min-width: 0;
	}
	.field-col span,
	.num-field span {
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.editor-filters {
		padding-top: 0.55rem;
		border-top: 1px dashed var(--color-border);
	}
	.mono {
		font-family: var(--font-mono);
	}

	@media (max-width: 640px) {
		.field-col,
		.target-col {
			grid-column: 1 / -1;
		}
	}
	.proton-source-box {
		display: flex;
		flex-direction: column;
		gap: 0.35rem;
		padding: 0.45rem 0.6rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-primary);
	}
	.proton-source-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		flex-wrap: wrap;
	}
	.proton-source-label {
		font-size: 0.74rem;
		font-weight: 500;
		color: var(--color-text-secondary);
	}
	.proton-source-hint {
		margin: 0;
		font-size: 0.72rem;
		line-height: 1.35;
		color: var(--color-text-muted);
	}
</style>
