<script lang="ts">
	import { m } from '$lib/i18n';
	import { Dropdown, FieldHint } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import type { WarpProfile, WarpTargetMode, WarpTunnelRef } from '$lib/types/warpscout';
	import WarpFiltersEditor from './WarpFiltersEditor.svelte';
	import { LIMITS, modeLabel, profileTargetDescription, profileTargetSelectable, targetKey } from './warpscoutUi';

	interface Props {
		profile: WarpProfile;
		targets: WarpTunnelRef[];
		idPrefix: string;
	}

	let { profile = $bindable(), targets, idPrefix }: Props = $props();

	const MODE_ORDER: WarpTargetMode[] = ['kernel', 'native', 'system'];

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
</script>

<div class="profile-editor">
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
		<div class="num-field">
			<span class="field-label-row">
				<label for={`${idPrefix}-cooldown`}>{m.warpscout_cooldown_sec()}</label>
				<FieldHint
					text={m.warpscout_cooldown_tip()}
					ariaLabel={m.ui_field_help_aria({ label: m.warpscout_cooldown_sec() })}
				/>
			</span>
			<input
				id={`${idPrefix}-cooldown`}
				class="field-input mono"
				type="number"
				min={LIMITS.cooldownSec.min}
				max={LIMITS.cooldownSec.max}
				bind:value={profile.cooldownSec}
			/>
		</div>
	</div>

	<div class="editor-filters">
		<WarpFiltersEditor bind:filters={profile.filters} {idPrefix} proton={profile.provider === 'proton'} />
	</div>
</div>

<style>
	/* Окно профиля узкое: название и туннель во всю ширину, три числа в ряд. */
	.profile-editor {
		display: flex;
		flex-direction: column;
		gap: 0.65rem;
	}
	.editor-top {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 0.5rem;
		align-items: end;
	}
	.field-col,
	.target-col {
		grid-column: 1 / -1;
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
	.num-field > span,
	.num-field label {
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	/* Подпись с «?»: вид берёт у .num-field, а не у глобального стиля label. */
	.num-field label {
		min-width: 0;
		font: inherit;
		color: inherit;
	}
	.num-field > .field-label-row {
		overflow: visible;
	}
	.editor-filters {
		padding-top: 0.55rem;
		border-top: 1px dashed var(--color-border);
	}
	.mono {
		font-family: var(--font-mono);
	}
</style>
