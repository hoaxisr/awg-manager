<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Dropdown } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { tunnels } from '$lib/stores/tunnels';
	import type { WarpProfile, WarpTargetMode, WarpTunnelRef } from '$lib/types/warpscout';
	import WarpFiltersEditor from './WarpFiltersEditor.svelte';
	import {
		LIMITS,
		modeLabel,
		profileTargetDescription,
		profileTargetSelectable,
		targetKey,
		warpErrorMessage,
	} from './warpscoutUi';

	interface Props {
		profile: WarpProfile;
		targets: WarpTunnelRef[];
		idPrefix: string;
		ontargetschanged?: () => void | Promise<void>;
	}

	let { profile = $bindable(), targets, idPrefix, ontargetschanged }: Props = $props();

	const MODE_ORDER: WarpTargetMode[] = ['kernel', 'native', 'system', 'masque'];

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
		const nextMode = key.slice(0, ix) as WarpTargetMode;
		profile.targetMode = nextMode;
		profile.targetId = key.slice(ix + 1);
		// Тип профиля — по туннелю: у ProtonVPN автопилот меняет сервер, а не узел WARP.
		const t = targets.find((x) => x.mode === profile.targetMode && x.id === profile.targetId);
		if (t?.isProton) profile.provider = 'proton';
		else delete profile.provider;
		if (nextMode === 'masque') {
			profile.filters.protocol = 'masque';
			delete profile.filters.adaptive;
			delete profile.filters.searchSeconds;
		} else if (profile.filters.protocol === 'masque') {
			profile.filters.protocol = 'awg';
		}
	}

	const selectedTarget = $derived(
		targets.find(
			(t) =>
				targetKey(t.mode, t.id) ===
				(profile.targetId ? targetKey(profile.targetMode, profile.targetId) : ''),
		),
	);
	const outerWarpTargets = $derived(
		targets.filter(
			(t) =>
				t.isWarp &&
				!t.protected &&
				!t.viaIface &&
				!t.viaTunnelId &&
				!(selectedTarget && t.mode === selectedTarget.mode && t.id === selectedTarget.id),
		),
	);
	const canChangeVia = $derived(
		selectedTarget?.mode === 'native' || selectedTarget?.mode === 'system',
	);
	const matchedOuterVia = $derived.by(() => {
		if (!selectedTarget) return undefined;
		if (selectedTarget.viaMode && selectedTarget.viaTunnelId) {
			return outerWarpTargets.find(
				(o) => o.mode === selectedTarget.viaMode && o.id === selectedTarget.viaTunnelId,
			);
		}
		if (selectedTarget.viaIface) {
			return outerWarpTargets.find((o) => o.iface === selectedTarget.viaIface);
		}
		return undefined;
	});
	const currentViaKey = $derived.by(() => {
		if (!selectedTarget?.viaIface && !(selectedTarget?.viaMode && selectedTarget?.viaTunnelId)) {
			return '';
		}
		if (matchedOuterVia) return targetKey(matchedOuterVia.mode, matchedOuterVia.id);
		return selectedTarget.viaMode && selectedTarget.viaTunnelId
			? targetKey(selectedTarget.viaMode, selectedTarget.viaTunnelId)
			: `iface:${selectedTarget.viaIface}`;
	});
	const viaOptions = $derived.by((): DropdownOption[] => {
		const opts: DropdownOption[] = [
			{ value: '', label: m.warpscout_modal_via_direct() },
			...outerWarpTargets.map((o) => ({
				value: targetKey(o.mode, o.id),
				label: m.warpscout_modal_via_cascade({
					name: `${o.name}${o.iface ? ` (${o.iface})` : ''}`,
				}),
			})),
		];
		if (currentViaKey && !matchedOuterVia) {
			opts.splice(1, 0, {
				value: currentViaKey,
				label: m.warpscout_via_route_pill({
					name: selectedTarget?.viaLabel || selectedTarget?.viaIface || currentViaKey,
				}),
			});
		}
		return opts;
	});
	let savingVia = $state(false);
	let viaValue = $state(untrack(() => currentViaKey));
	$effect(() => {
		viaValue = currentViaKey;
	});

	async function changeCascade(next: string): Promise<void> {
		if (!selectedTarget || !canChangeVia || savingVia || next === currentViaKey) {
			viaValue = currentViaKey;
			return;
		}
		const outer = next === '' ? undefined : outerWarpTargets.find((o) => targetKey(o.mode, o.id) === next);
		if (next !== '' && !outer) {
			viaValue = currentViaKey;
			notifications.error(m.warpscout_modal_via_lost());
			return;
		}
		savingVia = true;
		try {
			await api.warpscoutSetTunnelVia({
				mode: selectedTarget.mode,
				targetId: selectedTarget.id,
				...(outer ? { viaMode: outer.mode, viaId: outer.id } : {}),
			});
			tunnels.invalidate();
			notifications.success(
				outer
					? m.warpscout_via_updated_cascade({ name: outer.name })
					: m.warpscout_via_updated_direct(),
			);
			await ontargetschanged?.();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			viaValue = currentViaKey;
			savingVia = false;
		}
	}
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

	{#if canChangeVia}
		<div class="cascade-row">
			<Dropdown
				label={m.warpscout_modal_via_label()}
				bind:value={viaValue}
				options={viaOptions}
				disabled={savingVia}
				fullWidth
				onchange={changeCascade}
			/>
		</div>
	{/if}

	<div class="editor-filters">
		<WarpFiltersEditor
			bind:filters={profile.filters}
			{idPrefix}
			proton={profile.provider === 'proton'}
			targetMode={profile.targetMode}
		/>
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
</style>
